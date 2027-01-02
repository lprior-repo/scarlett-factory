use axum::{
    body::{Body, to_bytes},
    extract::{Extension, Request},
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use scarlett_runtime::pg::tool_provider_connections::{
    Disconnection, ToolProviderConnectionKey, delete_tool_provider_connection_gated,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::path::PathBuf;

use super::factory_request_auth::{RequestAuth, RequestAuthError, resolve_request_auth};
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

    #[cfg(test)]
    fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            composio: None,
        }
    }
}

#[path = "factory-scarlett-api-providers-authorize.rs"]
mod authorize;
#[path = "factory-scarlett-api-provider-catalog-wire.rs"]
mod catalog_wire;
#[path = "factory-scarlett-api-providers-composio.rs"]
mod composio;
#[path = "factory-scarlett-api-providers-connection-status.rs"]
mod connection_status;
#[path = "factory-scarlett-api-providers-update-connection.rs"]
mod update_connection;
#[path = "factory-scarlett-api-provider-usage.rs"]
mod usage;

#[cfg(test)]
#[path = "factory-scarlett-api-providers-mounted-tests.rs"]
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

struct ToolsQuery {
    toolkit: Option<String>,
    search: Option<String>,
    page: ToolsIndex,
    per_page: ToolsIndex,
    apply: bool,
}

#[derive(Clone, Copy)]
struct ToolsIndex {
    numeric: f64,
    exact: Option<u64>,
}

fn radix_tools_index(raw: &str) -> Option<u64> {
    let value = raw.trim();
    for (prefix, radix) in [
        ("0x", 16_u64),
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
            return digits.chars().try_fold(0_u64, |number, digit| {
                number
                    .checked_mul(radix)?
                    .checked_add(u64::from(digit.to_digit(radix as u32)?))
            });
        }
    }
    None
}

fn tools_index_value(field: &str, raw: Option<&str>) -> Result<ToolsIndex, Value> {
    let Some(raw) = raw else {
        return Ok(ToolsIndex {
            numeric: if field == "page" { 1.0 } else { 50.0 },
            exact: Some(if field == "page" { 1_u64 } else { 50_u64 }),
        });
    };
    let trimmed = raw.trim();
    let exact = trimmed
        .parse::<u64>()
        .ok()
        .or_else(|| radix_tools_index(trimmed));
    let Some(number) = exact
        .map(|value| value as f64)
        .or_else(|| query_number_value(raw))
        .filter(|number| number.is_finite())
    else {
        return Err(numeric_query_issue(field, raw));
    };
    if number.fract() != 0.0 {
        return Err(field_issue(
            field,
            "Invalid input: expected int, received number",
        ));
    }
    if number <= 0.0 {
        return Err(field_issue(field, "Too small: expected number to be >0"));
    }
    Ok(ToolsIndex {
        numeric: number,
        exact,
    })
}

fn parse_tools_query(request: &Request) -> Result<ToolsQuery, Vec<Value>> {
    let Some(pairs) = super::query_pairs(request) else {
        return Err(vec![field_issue("query", "Invalid query encoding")]);
    };
    let query_value = |name: &str| {
        pairs
            .iter()
            .find_map(|(key, value)| (key == name).then(|| value.to_string()))
    };
    let toolkit = query_value("toolkit");
    let search = query_value("search");
    let raw_page = query_value("page");
    let raw_per_page = query_value("perPage");
    let page = tools_index_value("page", raw_page.as_deref());
    let per_page = tools_index_value("perPage", raw_per_page.as_deref());
    let (page, per_page) = match (page, per_page) {
        (Ok(page), Ok(per_page)) => (page, per_page),
        (page, per_page) => {
            let issues = [page.err(), per_page.err()].into_iter().flatten().collect();
            return Err(issues);
        }
    };
    Ok(ToolsQuery {
        apply: toolkit.is_some()
            || search.is_some()
            || raw_page.is_some()
            || raw_per_page.is_some(),
        toolkit,
        search: search.map(|needle| needle.to_lowercase()),
        page,
        per_page,
    })
}

fn tools_index_json(index: ToolsIndex) -> Value {
    if let Some(integer) = index.exact {
        Value::from(integer)
    } else {
        serde_json::Number::from_f64(index.numeric)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

fn tools_index_for_slice(index: ToolsIndex, page: bool) -> usize {
    if let Some(integer) = index.exact {
        integer
            .saturating_sub(if page { 1 } else { 0 })
            .min(usize::MAX as u64) as usize
    } else {
        let value = if page {
            index.numeric - 1.0
        } else {
            index.numeric
        };
        value as usize
    }
}

fn catalog_tools(mut value: Value, query: &ToolsQuery) -> Value {
    if !query.apply {
        return value;
    }
    let Some(items) = value.get_mut("data").and_then(Value::as_array_mut) else {
        return value;
    };
    items.retain(|item| {
        let toolkit_matches = query
            .toolkit
            .as_deref()
            .is_none_or(|requested| item.get("toolkit").and_then(Value::as_str) == Some(requested));
        let search_matches = query.search.as_deref().is_none_or(|needle| {
            item.get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| name.to_lowercase().contains(needle))
                || item
                    .get("description")
                    .and_then(Value::as_str)
                    .is_some_and(|description| description.to_lowercase().contains(needle))
        });
        toolkit_matches && search_matches
    });
    let total = items.len();
    let page_index = tools_index_for_slice(query.page, true);
    let per_page_index = tools_index_for_slice(query.per_page, false);
    let offset = page_index.saturating_mul(per_page_index);
    let start = offset.min(total);
    let end = start.saturating_add(per_page_index).min(total);
    items.drain(end..);
    items.drain(..start);
    value["pagination"] = json!({
        "total": total,
        "page": tools_index_json(query.page),
        "perPage": tools_index_json(query.per_page),
        "hasMore": end < total
    });
    value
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
async fn provider_read(
    pool: &PgPool,
    path: &str,
    request: Request,
    config: &ProviderRegistryConfig,
) -> Response {
    let headers = request.headers();
    let key = editor_error_key(path).unwrap_or("toolProviders");
    let tools_query = if request.method() == Method::GET && path.ends_with("/tools") {
        match parse_tools_query(&request) {
            Ok(query) => Some(query),
            Err(issues) => {
                return validation_errors("query parameters", issues, headers);
            }
        }
    } else {
        None
    };
    match configured_registry(config).await {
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
                if is_processor {
                    let list = providers
                        .values()
                        .filter(|provider| {
                            provider.get("enabled").and_then(Value::as_bool) != Some(false)
                        })
                        .map(|provider| provider_projection(provider, &["availablePhases"]))
                        .collect::<Vec<_>>();
                    return native_json(StatusCode::OK, json!({"providers": list}), headers);
                }
                return match catalog_wire::providers(&registry) {
                    Ok(body) => native_json(StatusCode::OK, body, headers),
                    Err(()) => error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Invalid provider registry",
                        headers,
                    ),
                };
            }
            let Some(rest) = tail.strip_prefix('/') else {
                return error(StatusCode::NOT_FOUND, "Not found", headers);
            };
            let (raw_id, route) = rest.split_once('/').unwrap_or((rest, ""));
            let decoded_id;
            let id = if key == "toolProviders" {
                decoded_id = super::hono_decode_component(raw_id);
                decoded_id.as_ref()
            } else {
                raw_id
            };
            let Some(provider) = providers.get(id) else {
                return error(StatusCode::NOT_FOUND, "Provider not found", headers);
            };
            if provider.get("enabled").and_then(Value::as_bool) == Some(false) {
                return error(StatusCode::NOT_FOUND, "Provider not found", headers);
            }
            if key == "processorProviders" {
                if route.is_empty() {
                    return native_json(
                        StatusCode::OK,
                        provider_projection(provider, &["availablePhases", "configSchema"]),
                        headers,
                    );
                }
                return error(StatusCode::NOT_FOUND, "Not found", headers);
            }
            if id == "composio" && composio::handles(route) {
                let auth = match resolve_request_auth(&request) {
                    Ok(auth) => auth,
                    Err(reason) => return request_auth_error(reason, headers),
                };
                let Some(client) = &config.composio else {
                    return composio::unconfigured(headers);
                };
                let query = composio::Query::parse(&request);
                let result = client.read(pool, &auth, provider, route, query).await;
                return composio::respond(result, headers);
            }
            let toolkit = query_value(&request, "toolkit");
            let (field, subroute) = if route == "connections" {
                ("connections", toolkit.as_deref().unwrap_or_default())
            } else if let Some(x) = route.strip_prefix("auth-status/") {
                ("authStatus", x)
            } else if let Some(connection) = route
                .strip_prefix("connections/")
                .and_then(|tail| tail.strip_suffix("/usage"))
            {
                let auth = match resolve_request_auth(&request) {
                    Ok(auth) => auth,
                    Err(reason) => return request_auth_error(reason, headers),
                };
                let connection = super::hono_decode_component(connection);
                return usage::read(
                    pool,
                    id,
                    &connection,
                    &auth.user_id,
                    toolkit.as_deref(),
                    headers,
                )
                .await;
            } else if let Some(x) = route
                .strip_prefix("tools/")
                .and_then(|x| x.strip_suffix("/schema"))
            {
                ("schemas", x)
            } else {
                (route, "")
            };
            if route == "tools" || route == "toolkits" {
                let field = if route == "tools" {
                    "tools"
                } else {
                    "toolkits"
                };
                let Some(value) = provider.get(field) else {
                    return error(
                        StatusCode::NOT_FOUND,
                        "Provider resource not found",
                        headers,
                    );
                };
                let normalized = if route == "tools" {
                    catalog_wire::tools(value)
                } else {
                    catalog_wire::toolkits(value)
                };
                return match normalized {
                    Ok(value) => {
                        let value = if route == "tools" {
                            if let Some(query) = tools_query.as_ref() {
                                catalog_tools(value, query)
                            } else {
                                value
                            }
                        } else {
                            value
                        };
                        native_json(StatusCode::OK, value, headers)
                    }
                    Err(()) => error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Invalid provider registry",
                        headers,
                    ),
                };
            }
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
        Ok(None) => {
            if request.method() == Method::GET && path == "/api/tool-providers" {
                return native_json(StatusCode::OK, json!({"providers": []}), headers);
            }
            missing_editor(key, headers)
        }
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
        Ok(body) => native_json(StatusCode::SERVICE_UNAVAILABLE, body, headers),
        Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to load Scarlett API registry",
            headers,
        ),
    }
}

async fn configured_tool_provider(
    config: &ProviderRegistryConfig,
    provider_id: &str,
    headers: &HeaderMap,
) -> Result<Value, Response> {
    let mut registry = match configured_registry(config).await {
        Ok(Some(registry)) => registry,
        Ok(None) => return Err(missing_editor("toolProviders", headers)),
        Err(_) => {
            return Err(error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Invalid provider registry",
                headers,
            ));
        }
    };
    let Some(providers) = registry
        .get_mut("toolProviders")
        .and_then(Value::as_object_mut)
    else {
        return Err(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Invalid provider registry",
            headers,
        ));
    };
    let Some(provider) = providers.remove(provider_id) else {
        return Err(error(StatusCode::NOT_FOUND, "Provider not found", headers));
    };
    if provider.get("enabled").and_then(Value::as_bool) == Some(false) {
        return Err(error(StatusCode::NOT_FOUND, "Provider not found", headers));
    }
    Ok(provider)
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
            return super::factory_scarlett_api_agents::root_not_expected(
                "undefined",
                &parts.headers,
            );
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

#[path = "factory-scarlett-api-providers-write.rs"]
mod write;
use write::handle_tool_provider;
async fn delete_connection(pool: &PgPool, request: Request, path: &str) -> Response {
    let headers = request.headers().clone();
    let auth = match resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(error) => return request_auth_error(error, &headers),
    };
    let Some((provider_id, connection_id)) = connection_path_identity(path) else {
        return not_found(&request);
    };
    let provider_id = super::hono_decode_component(provider_id).into_owned();
    let connection_id = super::hono_decode_component(connection_id).into_owned();
    let toolkit = query_value(&request, "toolkit");
    let force = query_value(&request, "force").is_some_and(|value| value == "true");
    match delete_tool_provider_connection_gated(
        pool,
        ToolProviderConnectionKey {
            author_id: &auth.user_id,
            provider_id: &provider_id,
            toolkit: toolkit.as_deref(),
            connection_id: &connection_id,
        },
        force,
    )
    .await
    {
        Ok(Disconnection::Deleted) => native_json(
            StatusCode::OK,
            json!({"ok": true, "revoked": false}),
            &headers,
        ),
        Ok(Disconnection::NotFound) => connection_not_found(&headers),
        Ok(Disconnection::Pinned(count)) => connection_pinned(&connection_id, count, &headers),
        Err(_) => connection_delete_failed(&headers),
    }
}

fn connection_pinned(connection_id: &str, count: i64, headers: &HeaderMap) -> Response {
    let message = format!(
        "Connection {connection_id} is still pinned by {count} agent(s). Pass ?force=true to disconnect anyway."
    );
    native_json(StatusCode::CONFLICT, json!({"error": message}), headers)
}

fn request_auth_error(auth_error: RequestAuthError, headers: &HeaderMap) -> Response {
    match auth_error {
        RequestAuthError::AuthRequired => error(StatusCode::UNAUTHORIZED, "unauthorized", headers),
        RequestAuthError::OrgRequired => {
            error(StatusCode::FORBIDDEN, "organization_required", headers)
        }
    }
}

fn connection_not_found(headers: &HeaderMap) -> Response {
    error(
        StatusCode::FORBIDDEN,
        "You do not have permission to disconnect this connection",
        headers,
    )
}

fn connection_delete_failed(headers: &HeaderMap) -> Response {
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Error disconnecting tool provider connection",
        headers,
    )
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
        return provider_read(&storage.pool, &path, request, &config).await;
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
    use replay_db_rs::{ReplayDb, ToolPaths};
    use std::sync::Arc;
    use tower::ServiceExt;

    fn mounted(url: &str, config: ProviderRegistryConfig) -> axum::Router {
        let storage =
            super::super::factory_scarlett_api_agent_controller::test_support::storage_at(url);
        let runtime = super::super::DispatchRuntime::new(
            storage.pool.clone(),
            tokio::sync::watch::channel(false).1,
        );
        super::super::factory_router::router_with_provider_registry(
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
            .method(Method::GET)
            .uri(path)
            .header("host", "localhost")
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
            assert!(super::super::factory_route_registry::is_registered(
                &Method::GET,
                path
            ));
        }

        let db = ReplayDb::start(ToolPaths::from_path().expect("find PostgreSQL tooling"))
            .await
            .expect("start isolated PostgreSQL");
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
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({"ok":true}));
        let (status, body) = get(
            configured.clone(),
            "/api/tool-providers/sample-tools/auth-status/sample-auth",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({"status":"complete"}));

        let (status, body) = get(
            configured.clone(),
            "/api/tool-providers/sample-tools/health",
            Some("https://foreign.example"),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body, json!({"error":"unauthorized"}));
        db.stop().await.expect("stop isolated PostgreSQL");
    }
}
