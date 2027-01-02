use axum::{
    body::{Body, to_bytes},
    extract::{Extension, Request},
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::path::PathBuf;
use tokio::io::AsyncReadExt;

use super::request_auth::{RequestAuth, RequestAuthError, resolve_request_auth};
use super::{ProjectReads, native_json};
const REGISTRY_SNAPSHOT: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/factory-scarlett-api-providers.snapshot.json"
));

enum ProviderBodyParseError {
    Empty,
    Invalid,
}

async fn parse_provider_body(body: Body) -> Result<Value, ProviderBodyParseError> {
    let bytes = to_bytes(body, 4_718_592)
        .await
        .map_err(|_| ProviderBodyParseError::Invalid)?;
    if bytes.is_empty() {
        return Err(ProviderBodyParseError::Empty);
    }
    serde_json::from_slice(&bytes).map_err(|_| ProviderBodyParseError::Invalid)
}

fn provider_projection(provider: &Value, fields: &[&str]) -> Value {
    let mut projection = provider
        .get("info")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for field in fields {
        if let Some(value) = provider.get(*field) {
            projection.insert((*field).to_owned(), value.clone());
        }
    }
    Value::Object(projection)
}

#[derive(Clone, Default)]
pub(super) struct ProviderRegistryConfig {
    path: Option<PathBuf>,
    composio: Option<composio::Client>,
}

impl ProviderRegistryConfig {
    pub(super) fn from_launch_environment() -> Self {
        Self {
            path: crate::launch_environment::var("SCARLETT_PROVIDER_REGISTRY").map(PathBuf::from),
            composio: composio::Client::from_environment(),
        }
    }

    pub(super) fn start_revocation_retries(&self, pool: PgPool, shutdown: tokio::sync::watch::Receiver<bool>) {
        if self.composio.is_some() {
            tokio::spawn(revoke::run(pool, self.clone(), shutdown));
        }
    }

    #[cfg(test)]
    fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            composio: None,
        }
    }
}

#[path = "providers-adapter.rs"]
mod adapter;
#[path = "providers-mcp.rs"]
mod mcp_adapter;
#[path = "providers-query.rs"]
mod query;
#[path = "providers-revoke.rs"]
mod revoke;
#[path = "provider-catalog-wire.rs"]
mod catalog_wire;
#[path = "providers-composio.rs"]
mod composio;
#[path = "providers-update-connection.rs"]
mod update_connection;
#[path = "provider-usage.rs"]
mod usage;

#[cfg(test)]
#[path = "providers-mounted-tests.rs"]
mod mounted_tests;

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

async fn configured_registry(config: &ProviderRegistryConfig) -> Result<Option<Value>, String> {
    let Some(path) = config.path.as_deref() else {
        return Ok(None);
    };
    if !path.is_absolute() {
        return Err("SCARLETT_PROVIDER_REGISTRY must be an absolute path".into());
    }
    const MAX_REGISTRY_BYTES: u64 = 4 * 1024 * 1024;
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|e| format!("Unable to read provider registry: {e}"))?;
    let mut raw = Vec::new();
    file.take(MAX_REGISTRY_BYTES + 1)
        .read_to_end(&mut raw)
        .await
        .map_err(|e| format!("Unable to read provider registry: {e}"))?;
    if raw.len() as u64 > MAX_REGISTRY_BYTES {
        return Err("Provider registry exceeds size limit".into());
    }
    let value: Value =
        serde_json::from_slice(&raw).map_err(|e| format!("Invalid provider registry JSON: {e}"))?;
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
                    issues.extend(
                        item.keys()
                            .filter(|key| !["connectionId", "toolkit"].contains(&key.as_str()))
                            .map(|key| {
                                field_issue(&format!("items.{index}.{key}"), "Unrecognized key")
                            }),
                    );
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
    let allowed = if authorize {
        &[
            "toolkit",
            "connectionId",
            "toolName",
            "config",
            "label",
            "scope",
        ][..]
    } else if connection_status {
        &["items"][..]
    } else {
        &["label"][..]
    };
    issues.extend(
        object
            .keys()
            .filter(|key| !allowed.contains(&key.as_str()))
            .map(|key| field_issue(key, "Unrecognized key")),
    );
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
        "POST" => matches!(route, "authorize" | "connection-status") || route.strip_prefix("tools/")
            .and_then(|tail| tail.strip_suffix("/execute"))
            .is_some_and(|slug| !slug.is_empty() && !slug.contains('/')),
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
    if request.method() == Method::DELETE
        && query_value(request, "toolkit").is_some_and(|value| value.is_empty())
    {
        issues.push(field_issue(
            "toolkit",
            "Too small: expected string to have >=1 characters",
        ));
    }
    issues
}
async fn processor_provider_read(path: &str, request: Request, config: &ProviderRegistryConfig) -> Response {
    let headers = request.headers();
    let registry = match configured_registry(config).await {
        Ok(Some(registry)) => registry,
        Ok(None) => return missing_editor("processorProviders", headers),
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "Invalid provider registry", headers),
    };
    let Some(providers) = registry["processorProviders"].as_object() else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "Invalid provider registry", headers);
    };
    let Some(raw_id) = path.strip_prefix("/api/processor-providers/") else {
        let list = providers.values().filter(|p| p["enabled"].as_bool() != Some(false))
            .map(|p| provider_projection(p, &["availablePhases"])).collect::<Vec<_>>();
        return native_json(StatusCode::OK, json!({"providers":list}), headers);
    };
    let id = super::hono_decode_component(raw_id);
    match providers.get(id.as_ref()).filter(|p| p["enabled"].as_bool() != Some(false)) {
        Some(provider) => native_json(StatusCode::OK, provider_projection(provider, &["availablePhases", "configSchema"]), headers),
        None => error(StatusCode::NOT_FOUND, "Provider not found", headers),
    }
}

fn project_auth(request: &Request) -> Result<RequestAuth, Response> {
    let auth = resolve_request_auth(request).map_err(|reason| request_auth_error(reason, request.headers()))?;
    if request.extensions().get::<crate::units::contract::principal::ApiPrincipal>().is_some_and(|principal| principal.require_user().is_err()) {
        return Err(error(StatusCode::FORBIDDEN, "User required", request.headers()));
    }
    if auth.project_id.is_none() {
        return Err(error(StatusCode::FORBIDDEN, "Project required", request.headers()));
    }
    Ok(auth)
}

fn missing_editor(key: &str, headers: &HeaderMap) -> Response {
    match registry_value().and_then(|snapshot| {
        snapshot
            .get(key)
            .cloned()
            .ok_or_else(|| serde_json::Error::io(std::io::Error::other("missing provider error")))
    }) {
        Ok(body) => native_json(StatusCode::SERVICE_UNAVAILABLE, body, headers),
        Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to load Scarlett API registry",
            headers,
        ),
    }
}

fn default_tool_provider(id: &str, config: &ProviderRegistryConfig) -> Option<Value> {
    let name = match id {
        "composio" if config.composio.is_some() => "Composio",
        "mcp" => "MCP",
        _ => return None,
    };
    Some(json!({"info":{"id":id,"name":name},"capabilities":{
        "multipleConnectionsPerToolkit":true,"batchConnectionStatus":true,
        "reauthorizeReusesConnectionId":true,"supportsRevoke":id == "composio"
    }}))
}

async fn configured_tool_provider(config: &ProviderRegistryConfig, provider_id: &str, headers: &HeaderMap) -> Result<Value, Response> {
    match configured_registry(config).await {
        Ok(Some(mut registry)) => {
            let provider = registry["toolProviders"].as_object_mut().and_then(|p| p.remove(provider_id));
            match provider {
                Some(provider) if provider["enabled"].as_bool() != Some(false) => return Ok(provider),
                Some(_) => return Err(error(StatusCode::NOT_FOUND, "Provider not found", headers)),
                None => {}
            }
        }
        Ok(None) if !matches!(provider_id, "mcp" | "composio") => return Err(missing_editor("toolProviders", headers)),
        Ok(None) => {}
        Err(_) => return Err(error(StatusCode::INTERNAL_SERVER_ERROR, "Invalid provider registry", headers)),
    }
    if provider_id == "composio" && config.composio.is_none() {
        return Err(error(StatusCode::SERVICE_UNAVAILABLE, "Provider adapter unavailable", headers));
    }
    default_tool_provider(provider_id, config).ok_or_else(|| error(StatusCode::NOT_FOUND, "Provider not found", headers))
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
    let body = match parse_provider_body(body).await {
        Ok(body) => body,
        Err(ProviderBodyParseError::Empty) => {
            return super::agents::root_not_expected("undefined", &parts.headers);
        }
        Err(ProviderBodyParseError::Invalid) => return invalid("Invalid request body"),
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
    let processors = parts.extensions.get::<std::sync::Arc<super::processor_registry::ProcessorRegistry>>();
    if let Some(processor) = processors.and_then(|registry| registry.resolve(processor_id)) {
        if phase != "input" && phase != "inputStep" {
            return invalid(&format!("Processor does not support {phase} phase"));
        }
        let mut messages = messages.clone();
        if processor.run(&body["config"], &mut messages).is_err() {
            return invalid("Invalid processor configuration or messages");
        }
        return native_json(StatusCode::OK, json!({
            "success":true, "phase":phase, "messages":messages,
            "messageList":{"messages":messages}
        }), &parts.headers);
    }
    error(StatusCode::NOT_FOUND, "Processor not found", &parts.headers)
}

fn not_found(request: &Request) -> Response {
    super::route_registry_api::not_found(request.headers())
}

#[path = "providers-write.rs"]
mod write;
use write::handle_tool_provider;
fn request_auth_error(auth_error: RequestAuthError, headers: &HeaderMap) -> Response {
    match auth_error {
        RequestAuthError::AuthRequired => error(StatusCode::UNAUTHORIZED, "unauthorized", headers),
        RequestAuthError::OrgRequired => {
            error(StatusCode::FORBIDDEN, "organization_required", headers)
        }
    }
}

fn connection_path_identity(path: &str) -> Option<(&str, &str)> {
    let tail = path.strip_prefix("/api/tool-providers/")?;
    let (provider_id, route) = tail.split_once('/')?;
    let connection_id = route.strip_prefix("connections/")?;
    (!provider_id.is_empty() && !connection_id.is_empty() && !connection_id.contains('/'))
        .then_some((provider_id, connection_id))
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let path = request.uri().path().to_owned();
    let config = request
        .extensions()
        .get::<ProviderRegistryConfig>()
        .cloned()
        .unwrap_or_default();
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
        return handle_tool_provider(&storage.pool, request, path, &config).await;
    }
    if provider_route {
        if !processor_provider_route_matches(request.method(), &path) {
            return not_found(&request);
        }
        return processor_provider_read(&path, request, &config).await;
    }
    if request.method() != Method::GET {
        return error(StatusCode::NOT_FOUND, "Not found", request.headers());
    }
    if path == "/api/processors" || processor_detail {
        let catalog = request.extensions()
            .get::<std::sync::Arc<super::processor_registry::ProcessorRegistry>>()
            .map(|registry| registry.catalog());
        let Some(catalog) = catalog else {
            return error(StatusCode::SERVICE_UNAVAILABLE, "Processor registry unavailable", request.headers());
        };
        if let Some(id) = processor_id.as_deref() {
            return match catalog.get(id) {
                Some(detail) => native_json(StatusCode::OK, detail.clone(), request.headers()),
                None => error(StatusCode::NOT_FOUND, "Processor not found", request.headers()),
            };
        }
        return native_json(StatusCode::OK, catalog, request.headers());
    }
    let parsed = registry_value().and_then(|snapshot| {
        snapshot
            .get("embedders")
            .cloned()
            .map(|body| (StatusCode::OK, body))
            .ok_or_else(|| {
                serde_json::Error::io(std::io::Error::other("missing Scarlett API registry entry"))
            })
    });
    match parsed {
        Ok((status, body)) => native_json(status, body, request.headers()),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Unable to load Scarlett API registry"}),
            request.headers(),
        ),
    }
}

#[cfg(test)]
mod configured_registry_tests {
    use super::*;
    use axum::{
        body::{Body, to_bytes},
        http::{Method, Request},
    };
    use std::sync::Arc;
    use tower::ServiceExt;

    fn mounted(url: &str, config: ProviderRegistryConfig) -> axum::Router {
        let storage = super::super::agent_controller::test_support::storage_at(url);
        let runtime = super::super::DispatchRuntime::new(
            storage.pool.clone(),
            tokio::sync::watch::channel(false).1,
        );
        super::super::router::router_with_provider_registry(
            storage,
            Arc::default(),
            Arc::new(tokio::sync::Notify::new()),
            super::super::Original::Disabled,
            runtime,
            config,
        )
    }

    async fn get(router: axum::Router, path: &str, origin: Option<&str>) -> (StatusCode, Value) {
        let builder = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::GET)
            .uri(path)
            .header("host", "localhost")
            .header("x-scarlett-project", super::mounted_tests::PROJECT_ID)
            .header("origin", origin.unwrap_or("http://localhost"));
        let response = router
            .oneshot(builder.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1_048_576).await.unwrap();
        let body = serde_json::from_slice(&bytes).unwrap();
        (status, body)
    }

    #[test]
    fn configured_registry_rejects_malformed_maps_and_mismatched_ids() {
        let malformed = json!({"processorProviders": [], "toolProviders": {}});
        assert!(validate_registry(malformed).is_err());
        let mut sample: Value = serde_json::from_str(include_str!(concat!(
            env!("OUT_DIR"),
            "/provider-registry-test-fixture.json"
        )))
        .expect("valid provider fixture");
        assert!(validate_registry(sample.clone()).is_ok());
        sample["toolProviders"]["sample-tools"]["info"]["id"] = json!("other");
        assert!(validate_registry(sample).is_err());
    }

    #[tokio::test]
    async fn mounted_tool_provider_reads_distinguish_disabled_from_fixture_readiness() {
        for path in [
            "/api/tool-providers",
            "/api/tool-providers/sample-tools/health",
            "/api/tool-providers/sample-tools/auth-status/sample-auth",
        ] {
            assert!(super::super::route_registry_api::is_registered(
                &Method::GET,
                path
            ));
        }

        let db = super::mounted_tests::start_db().await;
        let url = db.url();
        let fixture_dir = tempfile::tempdir().expect("create provider registry directory");
        let registry_path = fixture_dir.path().join("provider-registry.json");
        tokio::fs::write(
            &registry_path,
            include_str!(concat!(
                env!("OUT_DIR"),
                "/provider-registry-test-fixture.json"
            )),
        )
        .await
        .expect("write provider registry fixture");

        let unconfigured = mounted(&url, ProviderRegistryConfig::default());
        let (status, body) = get(
            unconfigured,
            "/api/tool-providers/sample-tools/health",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body, json!({"error":"Editor is not configured"}));

        let configured = mounted(&url, ProviderRegistryConfig::new(Some(registry_path)));
        let (status, body) = get(configured.clone(), "/api/tool-providers", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["providers"][0]["id"], "sample-tools");
        assert_eq!(
            body["providers"][0]["capabilities"],
            json!({"multipleConnectionsPerToolkit":false,"batchConnectionStatus":false,"reauthorizeReusesConnectionId":false})
        );
        let (status, body) = get(
            configured.clone(),
            "/api/tool-providers/sample-tools/health",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body, json!({"error":"Provider adapter unavailable"}));
        let (status, body) = get(
            configured.clone(),
            "/api/tool-providers/sample-tools/auth-status/sample-auth",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body, json!({"error":"Provider adapter unavailable"}));

        let (status, body) = get(
            configured.clone(),
            "/api/tool-providers/sample-tools/health",
            Some("https://foreign.example"),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body, json!({"error":"Authentication required."}));
        db.stop().await.expect("stop isolated PostgreSQL");
    }
}
