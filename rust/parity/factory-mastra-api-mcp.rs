//! Native reads for Scarlett's unconfigured MCP registry.
//!
//! `src/mastra/index.ts:131-154` sets up `MastraFactory` without `mcpServers`;
//! `@mastra/core/dist/mastra-DUCSRHKR.js:5494-5495` returns that registry from
//! `listMCPServers()`. The installed
//! `@mastra/deployer/node_modules/@mastra/server/dist/mcp-C7rIfLyo.js:38-128`
//! defines list/detail/tool-list reads, served under `/api` by
//! `@mastra/deployer/node_modules/@mastra/server/dist/server-adapter-BiJgaEVB.js:874-884`.
//! A2A cards use the generated offline registry because
//! `@mastra/deployer/node_modules/@mastra/server/dist/a2a-DYsJO-go.js:2078-2106`
//! resolves the agent and reads its instructions/tools at
//! `@mastra/deployer/node_modules/@mastra/server/dist/a2a-DYsJO-go.js:758-781`, producing
//! request-specific URLs. MCP transport and tool execution remain proxied:
//! `@mastra/mcp/dist/index.js:24283-24287,25275-25289,25430-25444`
//! lists request-context-authorized tools, serves HTTP transport, and executes live tools.

use axum::{
    body::to_bytes,
    extract::Request,
    http::{HeaderValue, Method, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};

use super::factory_mastra_api_builder::plain_not_found;
use super::{factory_health, factory_js_text, local_auth_host, native_json, native_raw_json};

fn a2a_agent_id(path: &str) -> Option<&str> {
    path.strip_prefix("/api/.well-known/")?
        .strip_suffix("/agent-card.json")
        .filter(|id| !id.is_empty() && !id.contains('/'))
}

fn public_origin(request: &Request) -> String {
    let headers = request.headers();
    if let Some(host) = headers
        .get("x-mastra-public-host")
        .or_else(|| headers.get("x-forwarded-host"))
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return format!("https://{host}");
    }
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return String::new();
    };
    let scheme = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map_or_else(
            || request.uri().scheme_str().map_or("http", |scheme| scheme),
            |value| value,
        );
    format!("{scheme}://{host}")
}

fn instruction_text(instructions: &Value) -> String {
    match instructions {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|item| match item {
                Value::String(text) if !text.is_empty() => Some(text.as_str()),
                Value::Object(object) => object.get("content").and_then(Value::as_str),
                _ => None,
            })
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(object) => object
            .get("content")
            .and_then(Value::as_str)
            .map_or_else(String::new, str::to_owned),
        _ => String::new(),
    }
}

fn card_skills(agent: &Value) -> Vec<Value> {
    agent
        .get("tools")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(serde_json::Map::iter)
        .map(|(tool_id, tool)| {
            let description = tool
                .get("description")
                .and_then(Value::as_str)
                .filter(|description| !description.is_empty())
                .map_or_else(|| format!("Tool: {tool_id}"), str::to_owned);
            json!({"id":tool_id,"name":tool_id,"description":description,"tags":["tool"]})
        })
        .collect()
}

fn card_body(agent_id: &str, agent: &Value, execution_url: &str, version_one: bool) -> Value {
    let name = agent
        .get("id")
        .and_then(Value::as_str)
        .map_or(agent_id, |value| value);
    let description = agent
        .get("instructions")
        .map_or_else(String::new, instruction_text);
    let provider = json!({"organization":"Mastra","url":"https://mastra.ai"});
    let skills = card_skills(agent);
    if version_one {
        json!({
            "name":name,
            "description":description,
            "provider":provider,
            "version":"1.0",
            "supportedInterfaces":[
                {"url":execution_url,"protocolBinding":"JSONRPC","protocolVersion":"0.3"},
                {"url":execution_url,"protocolBinding":"JSONRPC","protocolVersion":"1.0"}
            ],
            "capabilities":{
                "streaming":true,
                "pushNotifications":true,
                "extendedAgentCard":false
            },
            "defaultInputModes":["text/plain"],
            "defaultOutputModes":["text/plain"],
            "skills":skills
        })
    } else {
        json!({
            "name":name,
            "description":description,
            "url":execution_url,
            "provider":provider,
            "version":"1.0",
            "protocolVersion":"0.3.0",
            "additionalInterfaces":[],
            "supportsAuthenticatedExtendedCard":false,
            "security":[],
            "securitySchemes":{},
            "capabilities":{
                "streaming":true,
                "pushNotifications":true,
                "stateTransitionHistory":false,
                "extensions":[]
            },
            "defaultInputModes":["text/plain"],
            "defaultOutputModes":["text/plain"],
            "skills":skills
        })
    }
}

fn a2a_response(status: StatusCode, body: Value, headers: &axum::http::HeaderMap) -> Response {
    let mut response = native_json(status, body, headers);
    response.headers_mut().insert(
        header::VARY,
        HeaderValue::from_static("A2A-Version, Origin"),
    );
    response
}

fn serve_agent_card(id: &str, request: &Request, version_one: bool) -> Response {
    let registry = super::factory_mastra_api_agents::registry();
    let agent = registry.get("agents").and_then(|agents| agents.get(id));
    let Some(agent) = agent else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Agent with id {id} not found")}),
            request.headers(),
        );
    };
    let url = format!("{}{}/a2a/{id}", public_origin(request), "/api");
    a2a_response(
        StatusCode::OK,
        card_body(id, agent, &url, version_one),
        request.headers(),
    )
}

fn js_number(text: &str) -> f64 {
    let trimmed = text.trim();
    match trimmed {
        "" => 0.0,
        "Infinity" | "+Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        _ if trimmed
            .chars()
            .any(|c| c.is_ascii_alphabetic() && c != 'e' && c != 'E') =>
        {
            f64::NAN
        }
        _ => trimmed.parse().unwrap_or(f64::NAN),
    }
}

/// Zod's message for a coerced number: `None` when the value passes `int`, `min` and `max`.
fn number_message(number: f64, min: f64, max: Option<f64>) -> Option<String> {
    if number.is_nan() {
        return Some("Invalid input: expected number, received NaN".to_owned());
    }
    if number.fract() != 0.0 {
        return Some("Invalid input: expected int, received float".to_owned());
    }
    if number < min {
        return Some(format!("Too small: expected number to be >={min}"));
    }
    match max {
        Some(max) if number > max => Some(format!("Too big: expected number to be <={max}")),
        _ => None,
    }
}

fn query_error(field: &str, message: &str) -> Value {
    json!({"error":"Invalid query parameters","issues":[{"field":field,"message":message}]})
}

fn pagination_error(request: &Request) -> Option<Value> {
    let query = request.uri().query()?;
    form_urlencoded::parse(query.as_bytes()).find_map(|(key, value)| {
        if !matches!(key.as_ref(), "page" | "perPage" | "offset" | "limit") {
            return None;
        }
        let message = number_message(js_number(&value), 0.0, None)?;
        Some(query_error(&key, &message))
    })
}

fn tasks_query_error(request: &Request) -> Option<Value> {
    let query = request.uri().query()?;
    form_urlencoded::parse(query.as_bytes()).find_map(|(key, value)| {
        let message = match key.as_ref() {
            "limit" => number_message(js_number(&value), 1.0, Some(200.0))?,
            "cursor" | "surface" | "client" | "key" if value.is_empty() => {
                "Too small: expected string to have >=1 characters".to_owned()
            }
            _ => return None,
        };
        Some(query_error(&key, &message))
    })
}

fn transport_not_found(path: &str, headers: &axum::http::HeaderMap) -> Option<Response> {
    let id = path
        .strip_prefix("/api/mcp/")
        .and_then(|suffix| suffix.strip_suffix("/mcp"))
        .filter(|id| !id.is_empty() && !id.contains('/'))?;
    Some(native_json(
        StatusCode::NOT_FOUND,
        json!({"error": format!("MCP server '{id}' not found")}),
        headers,
    ))
}

fn server_scoped_not_found(path: &str, headers: &axum::http::HeaderMap) -> Option<Response> {
    let (id, route) = path.strip_prefix("/api/mcp/")?.split_once('/')?;
    if id.is_empty() {
        return None;
    }
    let message = match route {
        "sse" => format!("MCP server '{id}' not found"),
        "resources" | "events" | "tasks" | "tools" => {
            format!("MCP server with ID '{id}' not found")
        }
        _ => match route.strip_prefix("tools/") {
            Some(tool) if !tool.is_empty() && !tool.contains('/') => {
                format!("MCP server with ID '{id}' not found")
            }
            _ => return None,
        },
    };
    Some(native_json(
        StatusCode::NOT_FOUND,
        json!({"error": message}),
        headers,
    ))
}

const POST_BODY_LIMIT: usize = 4_718_592;

/// Body validation that the shipped MCP handlers run before the server lookup.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PostSchema {
    None,
    Object,
    Poll,
    Emit,
    FindTask,
    TaskInput,
    ResourceRead,
}

/// Classifies a POST route under `/api/mcp/{server_id}/` and formats its unknown-server 404.
/// `messages` uses the transport wording; the other routes use the server-ID wording.
fn post_route(path: &str) -> Option<(PostSchema, String)> {
    let (id, route) = path.strip_prefix("/api/mcp/")?.split_once('/')?;
    if id.is_empty() || route.split('/').any(str::is_empty) {
        return None;
    }
    let segments: Vec<&str> = route.split('/').collect();
    let (schema, message) = match segments.as_slice() {
        ["messages"] => (PostSchema::None, format!("MCP server '{id}' not found")),
        ["resources", "read"] => (
            PostSchema::ResourceRead,
            format!("MCP server with ID '{id}' not found"),
        ),
        ["events", _, "poll"] => (
            PostSchema::Poll,
            format!("MCP server with ID '{id}' not found"),
        ),
        ["events", _, "stream"] | ["tools", _, "execute"] => (
            PostSchema::Object,
            format!("MCP server with ID '{id}' not found"),
        ),
        ["tasks", _, "cancel"] => (
            PostSchema::None,
            format!("MCP server with ID '{id}' not found"),
        ),
        ["events", _, "emit"] => (
            PostSchema::Emit,
            format!("MCP server with ID '{id}' not found"),
        ),
        ["tasks", "find"] => (
            PostSchema::FindTask,
            format!("MCP server with ID '{id}' not found"),
        ),
        ["tasks", _, "input"] => (
            PostSchema::TaskInput,
            format!("MCP server with ID '{id}' not found"),
        ),
        _ => return None,
    };
    Some((schema, message))
}

/// Zod's name for the received value in `Invalid input: expected X, received Y`.
fn received(value: Option<&Value>) -> &'static str {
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

fn invalid_input(expected: &str, field: &str, value: Option<&Value>) -> Value {
    json!({
        "field": field,
        "message": format!("Invalid input: expected {expected}, received {}", received(value)),
    })
}

fn schema_issues(schema: PostSchema, body: &Value) -> Vec<Value> {
    match schema {
        PostSchema::None | PostSchema::Object => Vec::new(),
        PostSchema::Poll => match body.get("maxEvents") {
            None => Vec::new(),
            Some(Value::Number(number)) => {
                number_message(number.as_f64().unwrap_or(f64::NAN), 1.0, Some(1000.0))
                    .map(|message| json!({"field": "maxEvents", "message": message}))
                    .into_iter()
                    .collect()
            }
            other => vec![invalid_input("number", "maxEvents", other)],
        },
        PostSchema::Emit => match body.get("data") {
            Some(Value::Object(_)) => Vec::new(),
            other => vec![invalid_input("record", "data", other)],
        },
        PostSchema::ResourceRead => match body.get("uri") {
            Some(Value::String(_)) => Vec::new(),
            other => vec![invalid_input("string", "uri", other)],
        },
        PostSchema::FindTask => match body.get("taskId") {
            Some(Value::String(task_id)) => match task_id.encode_utf16().count() {
                0 => vec![
                    json!({"field": "taskId", "message": "Too small: expected string to have >=1 characters"}),
                ],
                length if length > 512 => {
                    vec![
                        json!({"field": "taskId", "message": "Too big: expected string to have <=512 characters"}),
                    ]
                }
                _ => Vec::new(),
            },
            other => vec![invalid_input("string", "taskId", other)],
        },
        PostSchema::TaskInput => match body.get("inputResponses") {
            Some(Value::Object(responses)) => responses
                .iter()
                .filter(|(_, value)| !value.is_object())
                .map(|(key, value)| {
                    invalid_input("record", &format!("inputResponses.{key}"), Some(value))
                })
                .collect(),
            other => vec![invalid_input("record", "inputResponses", other)],
        },
    }
}

/// Answers the POST routes the way the original does: the body is read and validated before the
/// server lookup, so a valid body gets the unknown-server 404 and a bad body gets 400 issues.
async fn post_server_not_found(request: Request) -> Response {
    let Some((schema, not_found)) = post_route(request.uri().path()) else {
        return plain_not_found(request.headers());
    };
    let (parts, body) = request.into_parts();
    let bytes = match to_bytes(body, POST_BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error": not_found}),
                &parts.headers,
            );
        }
    };
    let body = if bytes.is_empty() {
        json!({})
    } else if let Some(message) = factory_js_text::json_parse_error(&bytes) {
        return native_raw_json(
            StatusCode::BAD_REQUEST,
            format!(
                r#"{{"error":"Invalid request body","issues":[{{"field":"body","message":{}}}]}}"#,
                factory_js_text::json_string_literal(&message)
            ),
            &parts.headers,
        );
    } else {
        let text = String::from_utf8_lossy(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes));
        match serde_json::from_str::<Value>(&text) {
            Ok(body) => body,
            Err(error) => {
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({
                        "error": "Invalid request body",
                        "issues": [{"field": "body", "message": error.to_string()}],
                    }),
                    &parts.headers,
                );
            }
        }
    };
    if schema != PostSchema::None && !body.is_object() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "Invalid request body",
                "issues": [invalid_input("object", "root", Some(&body))],
            }),
            &parts.headers,
        );
    }
    let issues = schema_issues(schema, &body);
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": issues}),
            &parts.headers,
        );
    }
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": not_found}),
        &parts.headers,
    )
}

pub(super) async fn handle(request: Request) -> Response {
    if request.method() == Method::OPTIONS {
        return factory_health::options(request.headers());
    }
    if !local_auth_host(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    // Hono answers HEAD through its GET handlers; hyper omits the body of a HEAD response.
    let method = request.method().clone();
    if method != Method::GET && method != Method::HEAD {
        // MCP transport: POST /api/mcp/{server_id}/mcp
        if let Some(response) = transport_not_found(request.uri().path(), request.headers()) {
            return response;
        }
        if method == Method::POST {
            return post_server_not_found(request).await;
        }
        return plain_not_found(request.headers());
    }
    if !super::factory_catalog_routes::local_origin(request.headers()) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    let path = request.uri().path();
    if let Some(id) = a2a_agent_id(path) {
        let version = request
            .headers()
            .get("A2A-Version")
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .map_or("0.3", |value| value);
        return match version {
            "0.3" => serve_agent_card(id, &request, false),
            "1.0" => serve_agent_card(id, &request, true),
            _ => a2a_response(
                StatusCode::BAD_REQUEST,
                json!({
                    "jsonrpc":"2.0",
                    "id":null,
                    "error":{
                        "code":-32009,
                        "message":format!("Version not supported: {version}"),
                        "data":{"version":version}
                    }
                }),
                request.headers(),
            ),
        };
    }
    if path == "/api/mcp/v0/servers" {
        if let Some(error) = pagination_error(&request) {
            return native_json(StatusCode::BAD_REQUEST, error, request.headers());
        }
        return native_json(
            StatusCode::OK,
            json!({"servers": [], "total_count": 0, "next": null}),
            request.headers(),
        );
    }
    if let Some(id) = path
        .strip_prefix("/api/mcp/v0/servers/")
        .filter(|id| !id.is_empty() && !id.contains('/'))
    {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": format!("MCP server with ID '{id}' not found")}),
            request.headers(),
        );
    }
    if post_route(path).is_some() {
        return plain_not_found(request.headers());
    }
    let is_tasks_list = path
        .strip_prefix("/api/mcp/")
        .and_then(|suffix| suffix.strip_suffix("/tasks"))
        .is_some_and(|id| !id.is_empty() && !id.contains('/'));
    if is_tasks_list && let Some(error) = tasks_query_error(&request) {
        return native_json(StatusCode::BAD_REQUEST, error, request.headers());
    }
    if let Some(response) = server_scoped_not_found(path, request.headers()) {
        return response;
    }
    if let Some(response) = transport_not_found(path, request.headers()) {
        return response;
    }
    plain_not_found(request.headers())
}
