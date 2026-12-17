use axum::{
    body::to_bytes,
    extract::Request,
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use std::path::Path;

use super::native_json;
const REGISTRY_SNAPSHOT: &str = include_str!("factory-mastra-api-providers.snapshot.json");

#[cfg(test)]
static REGISTRY_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(test)]
static REGISTRY_PATH_OVERRIDE: std::sync::RwLock<Option<Option<std::path::PathBuf>>> =
    std::sync::RwLock::new(None);

#[cfg(test)]
struct RegistryPathOverrideGuard;

#[cfg(test)]
impl Drop for RegistryPathOverrideGuard {
    fn drop(&mut self) {
        if let Ok(mut path) = REGISTRY_PATH_OVERRIDE.write() {
            *path = None;
        }
    }
}

#[cfg(test)]
fn override_registry_path(path: Option<std::path::PathBuf>) -> RegistryPathOverrideGuard {
    if let Ok(mut current) = REGISTRY_PATH_OVERRIDE.write() {
        *current = Some(path);
    }
    RegistryPathOverrideGuard
}

#[cfg(test)]
fn registry_path() -> Option<String> {
    if let Ok(path) = REGISTRY_PATH_OVERRIDE.read()
        && let Some(path) = path.as_ref()
    {
        return path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned());
    }
    crate::launch_environment::var("SCARLETT_PROVIDER_REGISTRY")
}

fn registry_value() -> Result<Value, serde_json::Error> {
    serde_json::from_str(REGISTRY_SNAPSHOT)
}

fn validate_registry(value: Value) -> Result<Value, String> {
    let object = value
        .as_object()
        .ok_or("Provider registry must be a JSON object")?;
    for key in ["processorProviders", "toolProviders"] {
        let providers = object
            .get(key)
            .and_then(Value::as_object)
            .ok_or_else(|| format!("Provider registry requires object field {key}"))?;
        for (id, provider) in providers {
            if id.trim().is_empty()
                || !id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                || !provider.is_object()
                || provider["info"]["id"].as_str() != Some(id.as_str())
                || (key == "processorProviders" && !provider["availablePhases"].is_array())
            {
                return Err(format!(
                    "Provider registry {key}.{id} has invalid ID or metadata"
                ));
            }
        }
    }
    Ok(value)
}

async fn configured_registry() -> Result<Option<Value>, String> {
    let Some(path) = crate::launch_environment::var("SCARLETT_PROVIDER_REGISTRY") else {
        return Ok(None);
    };
    let path = Path::new(&path);
    if !path.is_absolute() {
        return Err("SCARLETT_PROVIDER_REGISTRY must be an absolute path".into());
    }
    let raw = tokio::fs::read_to_string(path)
        .await
        .map_err(|e| format!("Unable to read provider registry: {e}"))?;
    let value: Value =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid provider registry JSON: {e}"))?;
    Ok(Some(validate_registry(value)?))
}

#[cfg(test)]
async fn configured_registry() -> Result<Option<Value>, String> {
    let Some(path) = registry_path() else {
        return Ok(None);
    };
    let path = Path::new(&path);
    if !path.is_absolute() {
        return Err("SCARLETT_PROVIDER_REGISTRY must be an absolute path".into());
    }
    let raw = tokio::fs::read_to_string(path)
        .await
        .map_err(|e| format!("Unable to read provider registry: {e}"))?;
    let value: Value =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid provider registry JSON: {e}"))?;
    Ok(Some(validate_registry(value)?))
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
async fn provider_read(path: &str, request: Request) -> Response {
    let headers = request.headers();
    let key = editor_error_key(path).unwrap_or("toolProviders");
    match configured_registry().await {
        Ok(Some(registry)) => {
            let Some(providers) = registry.get(key).and_then(Value::as_object) else {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Invalid provider registry",
                    headers,
                );
            };
            let tail = path
                .strip_prefix(if key == "processorProviders" {
                    "/api/processor-providers"
                } else {
                    "/api/tool-providers"
                })
                .unwrap_or("");
            if tail.is_empty() {
                let is_processor = key == "processorProviders";
                let list = providers
                    .values()
                    .map(|provider| {
                        let mut item = provider
                            .get("info")
                            .and_then(Value::as_object)
                            .cloned()
                            .unwrap_or_default();
                        for field in if is_processor {
                            &["availablePhases"][..]
                        } else {
                            &["displayName", "capabilities"][..]
                        } {
                            if let Some(value) = provider.get(field) {
                                item.insert((*field).to_owned(), value.clone());
                            }
                        }
                        Value::Object(item)
                    })
                    .collect::<Vec<_>>();
                return native_json(StatusCode::OK, json!({"providers": list}), headers);
            }
            let Some(rest) = tail.strip_prefix('/') else {
                return error(StatusCode::NOT_FOUND, "Not found", headers);
            };
            let (id, route) = rest.split_once('/').unwrap_or((rest, ""));
            let Some(provider) = providers.get(id) else {
                return error(StatusCode::NOT_FOUND, "Provider not found", headers);
            };
            if key == "processorProviders" {
                if route.is_empty() {
                    let mut detail = provider
                        .get("info")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    for field in ["availablePhases", "configSchema"] {
                        if let Some(value) = provider.get(field) {
                            detail.insert(field.to_owned(), value.clone());
                        }
                    }
                    return native_json(StatusCode::OK, Value::Object(detail), headers);
                }
                return error(StatusCode::NOT_FOUND, "Not found", headers);
            }
            let toolkit = query_value(&request, "toolkit");
            let (field, subroute) = if route == "connections" {
                ("connections", toolkit.as_deref().unwrap_or_default())
            } else if let Some(x) = route.strip_prefix("auth-status/") {
                ("authStatus", x)
            } else if let Some(x) = route
                .strip_prefix("connections/")
                .and_then(|x| x.strip_suffix("/usage"))
            {
                ("usage", x)
            } else if let Some(x) = route
                .strip_prefix("tools/")
                .and_then(|x| x.strip_suffix("/schema"))
            {
                ("schemas", x)
            } else {
                (route, "")
            };
            let value = provider.get(field).and_then(|v| {
                if subroute.is_empty() {
                    Some(v.clone())
                } else {
                    v.get(subroute).cloned()
                }
            });
            match value {
                Some(value) if field == "authStatus" => {
                    native_json(StatusCode::OK, json!({"status":value}), headers)
                }
                Some(value) => native_json(StatusCode::OK, value, headers),
                None => error(
                    StatusCode::NOT_FOUND,
                    "Provider resource not found",
                    headers,
                ),
            }
        }
        Ok(None) => missing_editor(key, headers),
        Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Invalid provider registry",
            headers,
        ),
    }
}

fn missing_editor(key: &str, headers: &HeaderMap) -> Response {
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

fn provider_write_unavailable(headers: &HeaderMap) -> Response {
    if crate::launch_environment::var("SCARLETT_PROVIDER_REGISTRY").is_none() {
        return missing_editor("toolProviders", headers);
    }
    error(
        StatusCode::NOT_IMPLEMENTED,
        "Provider registry is read-only",
        headers,
    )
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
    if bytes.is_empty() {
        return super::factory_mastra_api_agents::root_not_expected("undefined", &parts.headers);
    }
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

fn not_found(request: &Request) -> Response {
    super::factory_route_registry::not_found(request.headers())
}

async fn handle_tool_provider(request: Request, path: String) -> Response {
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
        return provider_write_unavailable(&parts.headers);
    }
    let issues = tool_provider_query_issues(&request, &path);
    if !issues.is_empty() {
        return validation_errors("query parameters", issues, request.headers());
    }
    if request.method() != Method::GET {
        return provider_write_unavailable(request.headers());
    }
    provider_read(&path, request).await
}

pub(super) async fn handle(request: Request) -> Response {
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
        return handle_tool_provider(request, path).await;
    }
    if provider_route {
        if !processor_provider_route_matches(request.method(), &path) {
            return not_found(&request);
        }
        return provider_read(&path, request).await;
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

#[cfg(test)]
mod configured_registry_tests {
    use super::*;

    #[test]
    fn fixture_registry_has_valid_provider_maps_and_nested_get_payloads() {
        let registry: Value =
            serde_json::from_str(include_str!("../tools/fixtures/provider-registry.json")).unwrap();
        for key in ["processorProviders", "toolProviders"] {
            assert!(registry.get(key).and_then(Value::as_object).is_some());
        }
        let tool = &registry["toolProviders"]["sample-tools"];
        for key in [
            "toolkits",
            "tools",
            "schemas",
            "health",
            "authStatus",
            "connections",
            "connection-fields",
            "usage",
        ] {
            assert!(tool.get(key).is_some(), "missing {key}");
        }
    }

    #[test]
    fn configured_registry_rejects_malformed_maps_and_mismatched_ids() {
        let malformed = json!({"processorProviders": [], "toolProviders": {}});
        assert!(validate_registry(malformed).is_err());
        let mut sample: Value =
            serde_json::from_str(include_str!("../tools/fixtures/provider-registry.json")).unwrap();
        assert!(validate_registry(sample.clone()).is_ok());
        sample["toolProviders"]["sample-tools"]["info"]["id"] = json!("other");
        assert!(validate_registry(sample).is_err());
    }

    #[tokio::test]
    async fn mounted_tool_provider_reads_distinguish_disabled_from_fixture_readiness() {
        use axum::{
            Router,
            body::{Body, to_bytes},
            middleware::from_fn,
            routing::any,
        };
        use tower::ServiceExt;

        let _serial = REGISTRY_TEST_LOCK.lock().await;
        for path in [
            "/api/tool-providers",
            "/api/tool-providers/sample-tools/health",
            "/api/tool-providers/sample-tools/auth-status/sample-auth",
        ] {
            assert!(super::super::factory_route_registry::is_registered(
                &Method::GET,
                path
            ));
        }
        let _override = override_registry_path(None);
        let router = Router::new()
            .route("/api/tool-providers", any(handle))
            .route("/api/tool-providers/{*rest}", any(handle))
            .layer(from_fn(super::super::factory_mastra_api_gate::handle));

        async fn get(
            router: &Router,
            origin: &str,
            path: &str,
            bearer: bool,
        ) -> (StatusCode, Value) {
            let mut builder = axum::http::Request::builder()
                .method(Method::GET)
                .uri(path)
                .header("host", "localhost")
                .header("origin", origin);
            if bearer {
                builder = builder.header("authorization", "Bearer fixture-scoped-token");
            }
            let request = builder
                .body(Body::empty())
                .expect("valid request");
            let response = router
                .clone()
                .oneshot(request)
                .await
                .expect("mounted route responds");
            let status = response.status();
            let bytes = to_bytes(response.into_body(), 1_048_576)
                .await
                .expect("bounded response body");
            (status, serde_json::from_slice(&bytes).expect("JSON response"))
        }

        let (status, body) = get(
            &router,
            "http://localhost",
            "/api/tool-providers/sample-tools/health",
            true,
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body, json!({"error":"Editor is not configured"}));

        let fixture = std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../tools/fixtures/provider-registry.json"
        ));
        let _fixture_override = override_registry_path(Some(fixture));
        let (status, body) = get(
            &router,
            "http://localhost",
            "/api/tool-providers",
            true,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["providers"][0]["id"], "sample-tools");
        assert_eq!(body["providers"][0]["capabilities"]["oauth"], false);

        let (status, body) = get(
            &router,
            "http://localhost",
            "/api/tool-providers/sample-tools/health",
            true,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({"ok":true}));

        let (status, body) = get(
            &router,
            "http://localhost",
            "/api/tool-providers/sample-tools/health",
            false,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({"ok":true}));

        let (status, body) = get(
            &router,
            "http://localhost",
            "/api/tool-providers/sample-tools/auth-status/sample-auth",
            true,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({"status":"complete"}));

        let (status, body) = get(
            &router,
            "https://foreign.example",
            "/api/tool-providers/sample-tools/health",
            true,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body, json!({"error":"unauthorized"}));
    }
}
