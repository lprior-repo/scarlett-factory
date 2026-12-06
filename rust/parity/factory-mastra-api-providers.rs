//! Native catalogs and observed missing-editor errors for Mastra's provider APIs.
//! Only adapter operations that may perform provider I/O retain the original handler.
//! Factory authenticates before route dispatch (`@mastra/factory/dist/factory.js:1654-1660`;
//! `auth.js:657-684`). Provider definitions are in server/handlers/processors.js:94-203,
//! server/handlers/processor-providers.js:10-61, and server/handlers/tool-providers.js:69-456.
//! Tool-provider handlers call `requireEditor` before adapter I/O; the shipped registry's
//! missing-editor response is native (`server/handlers/tool-providers.js:30-32`).

use axum::{
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

use super::{Original, native_json, original};
const REGISTRY_SNAPSHOT: &str = include_str!("factory-mastra-api-providers.snapshot.json");

fn registry_value() -> Result<Value, serde_json::Error> {
    serde_json::from_str(REGISTRY_SNAPSHOT)
}

fn editor_error_key(path: &str) -> Option<&'static str> {
    if path == "/api/processor-providers" || path.starts_with("/api/processor-providers/") {
        Some("processorProviders")
    } else if path == "/api/tool-providers" || path.starts_with("/api/tool-providers/") {
        Some("toolProviders")
    } else {
        None
    }
}

fn processor_id(path: &str) -> Option<&str> {
    let id = path.strip_prefix("/api/processors/")?;
    (!id.is_empty() && !id.contains('/')).then_some(id)
}
fn processor_execute_id(path: &str) -> Option<&str> {
    let tail = path.strip_prefix("/api/processors/")?;
    let (id, suffix) = tail.split_once('/')?;
    (suffix == "execute" && !id.is_empty()).then_some(id)
}

fn error(status: StatusCode, message: &str, headers: &axum::http::HeaderMap) -> Response {
    native_json(status, json!({"error": message}), headers)
}

fn validation_error(
    context: &str,
    field: &str,
    message: &str,
    headers: &axum::http::HeaderMap,
) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({
            "error": format!("Invalid {context}"),
            "issues": [{"field": field, "message": message}]
        }),
        headers,
    )
}

fn validation_errors(context: &str, issues: Vec<Value>, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error": format!("Invalid {context}"), "issues": issues}),
        headers,
    )
}

fn field_issue(field: &str, message: impl Into<String>) -> Value {
    json!({"field": field, "message": message.into()})
}

fn value_kind(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn required_string_issue(value: Option<&Value>, field: &str) -> Option<Value> {
    (!matches!(value, Some(Value::String(_)))).then(|| {
        field_issue(
            field,
            format!(
                "Invalid input: expected string, received {}",
                value_kind(value)
            ),
        )
    })
}

fn optional_string_issue(value: Option<&Value>, field: &str) -> Option<Value> {
    value
        .filter(|value| !matches!(value, Value::String(_)))
        .map(|value| {
            field_issue(
                field,
                format!(
                    "Invalid input: expected string, received {}",
                    value_kind(Some(value))
                ),
            )
        })
}

fn label_issues(value: &str, field: &str, allow_empty: bool) -> Vec<Value> {
    let mut issues = Vec::new();
    if value.is_empty() && !allow_empty {
        issues.push(field_issue(field, "Connection label is required"));
    }
    if value.len() > 32 {
        issues.push(field_issue(
            field,
            "Connection label must be ≤ 32 characters",
        ));
    }
    let valid_characters = !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '-'));
    if !valid_characters && !(value.is_empty() && allow_empty) {
        issues.push(field_issue(
            field,
            "Connection label may only contain letters, digits, spaces, _ and -",
        ));
    }
    issues
}

fn provider_body_issues(body: &Value, authorize: bool, connection_status: bool) -> Vec<Value> {
    let Some(object) = body.as_object() else {
        return vec![field_issue(
            "",
            format!(
                "Invalid input: expected object, received {}",
                value_kind(Some(body))
            ),
        )];
    };
    let mut issues = Vec::new();
    if authorize {
        if let Some(issue) = required_string_issue(object.get("toolkit"), "toolkit") {
            issues.push(issue);
        }
        for field in ["connectionId", "toolName"] {
            if let Some(issue) = optional_string_issue(object.get(field), field) {
                issues.push(issue);
            }
        }
        if let Some(config) = object.get("config")
            && !config.is_object()
        {
            issues.push(field_issue(
                "config",
                format!(
                    "Invalid input: expected record, received {}",
                    value_kind(Some(config))
                ),
            ));
        }
        match object.get("label") {
            Some(Value::Null) | None => {}
            Some(Value::String(label)) => issues.extend(label_issues(label, "label", false)),
            Some(value) => issues.push(field_issue(
                "label",
                format!(
                    "Invalid input: expected string, received {}",
                    value_kind(Some(value))
                ),
            )),
        }
        if let Some(scope) = object.get("scope")
            && !matches!(
                scope.as_str(),
                Some("shared" | "per-author" | "caller-supplied")
            )
        {
            issues.push(field_issue(
                "scope",
                "Invalid option: expected one of \"shared\"|\"per-author\"|\"caller-supplied\"",
            ));
        }
    } else if connection_status {
        match object.get("items") {
            Some(Value::Array(items)) => {
                for (index, item) in items.iter().enumerate() {
                    let Some(item) = item.as_object() else {
                        issues.push(field_issue(
                            &format!("items.{index}"),
                            format!(
                                "Invalid input: expected object, received {}",
                                value_kind(Some(item))
                            ),
                        ));
                        continue;
                    };
                    for field in ["connectionId", "toolkit"] {
                        if let Some(issue) = required_string_issue(
                            item.get(field),
                            &format!("items.{index}.{field}"),
                        ) {
                            issues.push(issue);
                        }
                    }
                }
            }
            value => issues.push(field_issue(
                "items",
                format!(
                    "Invalid input: expected array, received {}",
                    value_kind(value)
                ),
            )),
        }
    } else {
        match object.get("label") {
            Some(Value::Null) => {}
            Some(Value::String(label)) if label.is_empty() => {}
            Some(Value::String(label)) => issues.extend(label_issues(label, "label", false)),
            _ => issues.push(field_issue("label", "Invalid input")),
        }
    }
    issues
}

fn query_value(request: &Request, name: &str) -> Option<String> {
    super::query_pairs(request)?
        .into_iter()
        .find_map(|(key, value)| (key == name).then(|| value.into_owned()))
}

fn query_number_value(input: &str) -> Option<f64> {
    let value = input.trim();
    if value.is_empty() {
        return Some(0.0);
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0b", 2),
        ("0B", 2),
        ("0o", 8),
        ("0O", 8),
    ] {
        if let Some(digits) = value.strip_prefix(prefix) {
            if digits.is_empty() {
                return None;
            }
            let mut number = 0.0_f64;
            for digit in digits.chars() {
                number = number * f64::from(radix) + f64::from(digit.to_digit(radix)?);
                if !number.is_finite() {
                    return Some(number);
                }
            }
            return Some(number);
        }
    }
    value.parse::<f64>().ok()
}

fn numeric_query_issue(field: &str, value: &str) -> Value {
    let received = match query_number_value(value) {
        Some(number) if number.is_infinite() && number.is_sign_negative() => "-Infinity",
        Some(number) if number.is_infinite() => "Infinity",
        _ => "NaN",
    };
    field_issue(
        field,
        format!("Invalid input: expected number, received {received}"),
    )
}

fn tool_provider_route_matches(method: &Method, path: &str) -> bool {
    if method == Method::GET && path == "/api/tool-providers" {
        return true;
    }
    let Some(tail) = path.strip_prefix("/api/tool-providers/") else {
        return false;
    };
    let Some((provider_id, route)) = tail.split_once('/') else {
        return false;
    };
    if provider_id.is_empty() {
        return false;
    }
    let connection_id = route
        .strip_prefix("connections/")
        .filter(|tail| !tail.is_empty());
    match method.as_str() {
        "GET" => {
            matches!(
                route,
                "toolkits" | "tools" | "connections" | "connection-fields" | "health"
            ) || route
                .strip_prefix("tools/")
                .and_then(|tail| tail.strip_suffix("/schema"))
                .is_some_and(|slug| !slug.is_empty() && !slug.contains('/'))
                || route
                    .strip_prefix("auth-status/")
                    .is_some_and(|auth_id| !auth_id.is_empty() && !auth_id.contains('/'))
                || connection_id
                    .and_then(|tail| tail.strip_suffix("/usage"))
                    .is_some_and(|id| !id.is_empty() && !id.contains('/'))
        }
        "POST" => matches!(route, "authorize" | "connection-status"),
        "PATCH" | "DELETE" => {
            connection_id.is_some_and(|id| !id.contains('/') && !id.ends_with("/usage"))
        }
        _ => false,
    }
}
// The processor registry exposes only its collection and ID lookup (processor-providers.js:10-61).
fn processor_provider_route_matches(method: &Method, path: &str) -> bool {
    method == Method::GET
        && (path == "/api/processor-providers"
            || path
                .strip_prefix("/api/processor-providers/")
                .is_some_and(|id| !id.is_empty() && !id.contains('/')))
}

fn positive_integer_query_issues(field: &str, value: &str, max: Option<f64>) -> Vec<Value> {
    let Some(number) = query_number_value(value).filter(|number| number.is_finite()) else {
        return vec![numeric_query_issue(field, value)];
    };
    let mut issues = Vec::new();
    if !number.fract().eq(&0.0) {
        issues.push(field_issue(
            field,
            "Invalid input: expected int, received number",
        ));
    }
    if number <= 0.0 {
        issues.push(field_issue(field, "Too small: expected number to be >0"));
    }
    if max.is_some_and(|max| number > max) {
        issues.push(field_issue(field, "Too big: expected number to be <=200"));
    }
    issues
}

fn tool_provider_query_issues(request: &Request, path: &str) -> Vec<Value> {
    let mut issues = Vec::new();
    if request.method() == Method::GET
        && (path.ends_with("/connections") || path.ends_with("/connection-fields"))
        && query_value(request, "toolkit").is_none()
    {
        issues.push(field_issue(
            "toolkit",
            "Invalid input: expected string, received undefined",
        ));
    }
    if request.method() == Method::GET && path.ends_with("/tools") {
        for name in ["page", "perPage"] {
            if let Some(value) = query_value(request, name)
                && query_number_value(&value).is_none_or(|number| !number.is_finite())
            {
                issues.push(numeric_query_issue(name, &value));
            }
        }
    }
    if request.method() == Method::GET && path.ends_with("/connections") {
        if let Some(scope) = query_value(request, "scope")
            && !matches!(scope.as_str(), "shared" | "per-author" | "caller-supplied")
        {
            issues.push(field_issue(
                "scope",
                "Invalid option: expected one of \"shared\"|\"per-author\"|\"caller-supplied\"",
            ));
        }
        for (name, max) in [("page", None), ("perPage", Some(200.0))] {
            if let Some(value) = query_value(request, name) {
                issues.extend(positive_integer_query_issues(name, &value, max));
            }
        }
    }
    if request.method() == Method::DELETE
        && query_value(request, "force")
            .is_some_and(|value| !matches!(value.as_str(), "true" | "false"))
    {
        issues.push(field_issue("force", "Invalid input"));
    }
    issues
}
fn provider_error(path: &str, headers: &axum::http::HeaderMap) -> Response {
    let key = editor_error_key(path).unwrap_or("toolProviders");
    match registry_value().and_then(|snapshot| {
        snapshot
            .get(key)
            .cloned()
            .ok_or_else(|| serde_json::Error::io(std::io::Error::other("missing provider error")))
    }) {
        Ok(body) => native_json(StatusCode::INTERNAL_SERVER_ERROR, body, headers),
        Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to load Mastra API registry",
            headers,
        ),
    }
}

fn valid_processor_messages(value: &Value) -> bool {
    value.as_array().is_some_and(|messages| {
        messages.iter().all(|message| {
            let Some(object) = message.as_object() else {
                return false;
            };
            object
                .get("role")
                .and_then(Value::as_str)
                .is_some_and(|role| {
                    matches!(role, "system" | "user" | "assistant" | "tool" | "signal")
                })
                && object.contains_key("content")
        })
    })
}

async fn execute_processor(request: Request, processor_id: &str) -> Response {
    let (parts, body) = request.into_parts();
    let invalid = |message| error(StatusCode::BAD_REQUEST, message, &parts.headers);
    let Ok(bytes) = to_bytes(body, 4_718_592).await else {
        return invalid("Invalid request body");
    };
    let Ok(body) = serde_json::from_slice::<Value>(&bytes) else {
        return invalid("Invalid request body");
    };
    let Some(object) = body.as_object() else {
        return invalid("Invalid request body");
    };
    let Some(phase) = object.get("phase").and_then(Value::as_str) else {
        return validation_error(
            "request body",
            "phase",
            "Invalid option: expected one of \"input\"|\"inputStep\"|\"outputStream\"|\"outputResult\"|\"outputStep\"|\"toolResult\"|\"llmRequest\"",
            &parts.headers,
        );
    };
    let Some(messages) = object.get("messages") else {
        return invalid("Invalid request body");
    };
    if !valid_processor_messages(messages) {
        return invalid("Invalid request body");
    }
    if !matches!(
        phase,
        "input"
            | "inputStep"
            | "outputStream"
            | "outputResult"
            | "outputStep"
            | "toolResult"
            | "llmRequest"
    ) {
        return validation_error(
            "request body",
            "phase",
            "Invalid option: expected one of \"input\"|\"inputStep\"|\"outputStream\"|\"outputResult\"|\"outputStep\"|\"toolResult\"|\"llmRequest\"",
            &parts.headers,
        );
    }
    if phase == "llmRequest" {
        return invalid(
            "llmRequest phase cannot be executed directly. It runs on the provider prompt during an agent call.",
        );
    }
    let Some(processor) = registry_value().ok().and_then(|snapshot| {
        snapshot
            .get("processorDetails")
            .and_then(|details| details.get(processor_id).cloned())
    }) else {
        return error(StatusCode::NOT_FOUND, "Processor not found", &parts.headers);
    };
    if phase == "outputStream" {
        return invalid("outputStream phase cannot be executed directly. Use streaming instead.");
    }
    let supports_phase = processor
        .get("phases")
        .and_then(Value::as_array)
        .is_some_and(|phases| phases.iter().any(|entry| entry.as_str() == Some(phase)));
    if phase == "inputStep" && supports_phase {
        let messages = messages.clone();
        return native_json(
            StatusCode::OK,
            json!({
                "success": true,
                "phase": phase,
                "messages": messages,
                "messageList": {"messages": messages}
            }),
            &parts.headers,
        );
    }
    let message = if phase == "toolResult" {
        format!("Unknown phase: {phase}")
    } else {
        format!("Processor does not support {phase} phase")
    };
    invalid(&message)
}

fn tool_provider_editor_error(path: &str, headers: &HeaderMap) -> Option<Response> {
    let key = editor_error_key(path)?;
    match registry_value() {
        Ok(snapshot) => snapshot
            .get(key)
            .filter(|body| body.get("error").is_some())
            .cloned()
            .map(|body| native_json(StatusCode::INTERNAL_SERVER_ERROR, body, headers)),
        Err(_) => Some(native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Unable to load Mastra API registry"}),
            headers,
        )),
    }
}
fn external_provider_operation(method: &Method, path: &str) -> bool {
    let Some(tail) = path.strip_prefix("/api/tool-providers/") else {
        return false;
    };
    let Some((provider_id, route)) = tail.split_once('/') else {
        return false;
    };
    if provider_id.is_empty() {
        return false;
    }
    match (method.as_str(), route) {
        ("GET", "toolkits" | "tools" | "connections" | "connection-fields" | "health") => true,
        ("POST", "authorize" | "connection-status") => true,
        ("GET", route) => {
            let tool_schema = route
                .strip_prefix("tools/")
                .and_then(|tail| tail.strip_suffix("/schema"))
                .is_some_and(|slug| !slug.is_empty() && !slug.contains('/'));
            let auth_status = route
                .strip_prefix("auth-status/")
                .is_some_and(|auth_id| !auth_id.is_empty() && !auth_id.contains('/'));
            tool_schema || auth_status
        }
        ("DELETE", route) => route
            .strip_prefix("connections/")
            .is_some_and(|connection_id| !connection_id.is_empty() && !connection_id.contains('/')),
        _ => false,
    }
}

// These validated adapter operations may reach provider I/O:
// tool-providers.js:104-114,118-143,147-168,173-228,232-251,255-275,281-370,
// 375-395,402-456,551-570.
async fn proxy_external_provider(original: Original, request: Request) -> Response {
    original::proxy(State(original), request).await
}

fn not_found(request: &Request) -> Response {
    super::factory_route_registry::not_found(request.headers())
}

async fn handle_tool_provider(original: Original, request: Request, path: String) -> Response {
    let is_authorize = request.method() == Method::POST && path.ends_with("/authorize");
    let is_connection_status =
        request.method() == Method::POST && path.ends_with("/connection-status");
    let is_connection_update = request.method() == Method::PATCH && path.contains("/connections/");
    if is_authorize || is_connection_status || is_connection_update {
        let (parts, body) = request.into_parts();
        let Ok(bytes) = to_bytes(body, 4_718_592).await else {
            return error(
                StatusCode::BAD_REQUEST,
                "Invalid request body",
                &parts.headers,
            );
        };
        let Ok(parsed) = serde_json::from_slice::<Value>(&bytes) else {
            return error(
                StatusCode::BAD_REQUEST,
                "Invalid request body",
                &parts.headers,
            );
        };
        let issues = provider_body_issues(&parsed, is_authorize, is_connection_status);
        if !issues.is_empty() {
            return validation_errors("request body", issues, &parts.headers);
        }
        let request = Request::from_parts(parts, Body::from(bytes));
        if external_provider_operation(request.method(), &path) {
            if let Some(response) = tool_provider_editor_error(&path, request.headers()) {
                return response;
            }
            return proxy_external_provider(original, request).await;
        }
        return provider_error(&path, request.headers());
    }

    let issues = tool_provider_query_issues(&request, &path);
    if !issues.is_empty() {
        return validation_errors("query parameters", issues, request.headers());
    }
    if external_provider_operation(request.method(), &path) {
        if let Some(response) = tool_provider_editor_error(&path, request.headers()) {
            return response;
        }
        return proxy_external_provider(original, request).await;
    }
    provider_error(&path, request.headers())
}

pub(super) async fn handle(State(original): State<Original>, request: Request) -> Response {
    let path = request.uri().path().to_owned();
    let processor_id = processor_id(&path).map(str::to_owned);
    let execute_id = processor_execute_id(&path).map(str::to_owned);
    let supported_catalog = matches!(path.as_str(), "/api/embedders" | "/api/processors");
    let provider_route = editor_error_key(&path).is_some();
    let processor_detail = processor_id.is_some();
    if !supported_catalog && !provider_route && !processor_detail && execute_id.is_none() {
        return not_found(&request);
    }
    if let Some(execute_id) = execute_id {
        if request.method() != Method::POST {
            return error(StatusCode::NOT_FOUND, "Not found", request.headers());
        }
        return execute_processor(request, &execute_id).await;
    }
    if path == "/api/tool-providers" || path.starts_with("/api/tool-providers/") {
        if !tool_provider_route_matches(request.method(), &path) {
            return not_found(&request);
        }
        return handle_tool_provider(original, request, path).await;
    }
    if provider_route {
        if !processor_provider_route_matches(request.method(), &path) {
            return not_found(&request);
        }
        return provider_error(&path, request.headers());
    }
    if request.method() != Method::GET {
        return error(StatusCode::NOT_FOUND, "Not found", request.headers());
    }
    let parsed = registry_value().and_then(|snapshot| {
        if let Some(processor_id) = processor_id.as_deref().filter(|_| processor_detail) {
            let detail = snapshot
                .get("processorDetails")
                .and_then(|details| details.get(processor_id));
            return match detail {
                Some(detail) => Ok((StatusCode::OK, detail.clone())),
                None => Ok((
                    StatusCode::NOT_FOUND,
                    json!({"error": "Processor not found"}),
                )),
            };
        }
        let key = match editor_error_key(&path) {
            Some(key) => key,
            None if path == "/api/embedders" => "embedders",
            None => "processors",
        };
        let status = if provider_route {
            StatusCode::INTERNAL_SERVER_ERROR
        } else {
            StatusCode::OK
        };
        snapshot
            .get(key)
            .cloned()
            .map(|body| (status, body))
            .ok_or_else(|| {
                serde_json::Error::io(std::io::Error::other("missing Mastra API registry entry"))
            })
    });
    match parsed {
        Ok((status, body)) => native_json(status, body, request.headers()),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Unable to load Mastra API registry"}),
            request.headers(),
        ),
    }
}
