use axum::{
    body::to_bytes,
    extract::Request,
    http::{HeaderValue, Method, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};

use super::builtin_mcp::registry::Hosted;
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

pub(super) fn a2a_response(
    status: StatusCode,
    body: Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    let mut response = native_json(status, body, headers);
    response.headers_mut().insert(
        header::VARY,
        HeaderValue::from_static("A2A-Version, Origin"),
    );
    response
}

async fn serve_agent_card(
    id: &str,
    storage: &super::ProjectReads,
    origin: String,
    headers: &axum::http::HeaderMap,
    version_one: bool,
) -> Response {
    let decoded = super::factory_mastra_api_workflows::run_detail::decode_segment(id);
    let agent = match super::factory_mastra_api_a2a::published(storage, &decoded).await {
        Ok(agent) => agent,
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                headers,
            );
        }
    };
    let Some(agent) = agent else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Agent with id {id} not found")}),
            headers,
        );
    };
    let url = format!("{origin}/api/a2a/{id}");
    a2a_response(
        StatusCode::OK,
        card_body(&decoded, &agent, &url, version_one),
        headers,
    )
}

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

fn query_number(values: &[&str]) -> f64 {
    if values.len() == 1 {
        return factory_js_text::js_number(values.first().copied());
    }
    factory_js_text::js_number(Some(&values.join(",")))
}

fn list_servers(request: &Request, hosted: Option<&Hosted>) -> Response {
    let pairs = form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
        .collect::<Vec<_>>();
    let mut numbers = [None; 4];
    for (field, slot) in ["page", "perPage", "offset", "limit"]
        .into_iter()
        .zip(&mut numbers)
    {
        let values = pairs
            .iter()
            .filter(|(key, _)| key == field)
            .map(|(_, value)| value.as_ref())
            .collect::<Vec<_>>();
        if !values.is_empty() {
            let number = query_number(&values);
            if let Some(message) = number_message(number, 0.0, None) {
                return native_json(
                    StatusCode::BAD_REQUEST,
                    query_error(field, &message),
                    request.headers(),
                );
            }
            *slot = Some(number);
        }
    }
    let [page, per_page, offset, limit] = numbers;
    let legacy = page.is_none() && per_page.is_none();
    let size = per_page.or(limit);
    let first = size.is_none_or(|n| {
        n > 0.0 && page.map_or_else(|| offset.unwrap_or_default() < n, |p| p == 0.0)
    });
    let servers = hosted
        .filter(|_| first)
        .map(Hosted::info)
        .into_iter()
        .collect::<Vec<_>>();
    let next = if hosted.is_some() && size == Some(0.0) {
        Some(if legacy {
            "/api/mcp/v0/servers?limit=0&offset=0".to_owned()
        } else {
            format!(
                "/api/mcp/v0/servers?perPage=0&page={}",
                page.unwrap_or_default() + 1.0
            )
        })
    } else {
        None
    };
    native_json(
        StatusCode::OK,
        json!({"servers":servers,"total_count":usize::from(hosted.is_some()),"next":next}),
        request.headers(),
    )
}

fn tasks_query_error(request: &Request) -> Option<Value> {
    let query = request.uri().query()?;
    tasks_query_error_query(query)
}

fn server_detail_query_error(request: &Request) -> Option<Value> {
    let query = request.uri().query()?;
    let values = form_urlencoded::parse(query.as_bytes())
        .filter(|(key, _)| key == "version")
        .map(|(_, value)| value.into_owned())
        .collect::<Vec<_>>();
    (values.len() > 1)
        .then(|| query_error("version", "Invalid input: expected string, received array"))
}

fn tasks_query_error_query(query: &str) -> Option<Value> {
    const STATUSES: [&str; 5] = [
        "working",
        "input_required",
        "completed",
        "failed",
        "cancelled",
    ];
    let pairs = form_urlencoded::parse(query.as_bytes()).collect::<Vec<_>>();
    ["limit", "cursor", "status", "surface", "client", "key"]
        .into_iter()
        .find_map(|field| {
            let values = pairs
                .iter()
                .filter(|(key, _)| key == field)
                .map(|(_, value)| value.as_ref())
                .collect::<Vec<_>>();
            let value = *values.first()?;
            let repeated = values.len() > 1;
            let message = match field {
                "limit" => number_message(query_number(&values), 1.0, Some(200.0))?,
                "cursor" | "surface" | "client" | "key" if repeated => {
                    "Invalid input: expected string, received array".to_owned()
                }
                "cursor" | "surface" | "client" | "key" if value.is_empty() => {
                    "Too small: expected string to have >=1 characters".to_owned()
                }
                "status" if repeated || !STATUSES.contains(&value) => format!(
                    "Invalid option: expected one of {}",
                    STATUSES
                        .iter()
                        .map(|status| format!("\"{status}\""))
                        .collect::<Vec<_>>()
                        .join("|")
                ),
                _ => return None,
            };
            Some(query_error(field, &message))
        })
}

fn transport_not_found(path: &str, headers: &axum::http::HeaderMap) -> Option<Response> {
    let id = path
        .strip_prefix("/api/mcp/")
        .and_then(|suffix| {
            suffix
                .strip_suffix("/mcp")
                .or_else(|| suffix.strip_suffix("/sse"))
        })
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
    let segments = route.split('/').collect::<Vec<_>>();
    let known_route = match segments.as_slice() {
        ["resources"] | ["events"] | ["tasks"] | ["tools"] => true,
        ["tools", tool] => !tool.is_empty(),
        _ => false,
    };
    if !known_route {
        return None;
    }
    let message = format!("MCP server with ID '{id}' not found");
    Some(native_json(
        StatusCode::NOT_FOUND,
        json!({"error": message}),
        headers,
    ))
}

const POST_BODY_LIMIT: usize = 4_718_592;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PostSchema {
    None,
    Object,
    Poll,
    EventStream,
    Emit,
    FindTask,
    TaskInput,
    ResourceRead,
}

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
        ["events", _, "stream"] => (
            PostSchema::EventStream,
            format!("MCP server with ID '{id}' not found"),
        ),
        ["tools", _, "execute"] => (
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
        PostSchema::Poll | PostSchema::EventStream => {
            let mut issues = Vec::new();
            if let Some(arguments) = body.get("arguments")
                && !arguments.is_object()
            {
                issues.push(invalid_input("record", "arguments", Some(arguments)));
            }
            if let Some(cursor) = body.get("cursor")
                && !cursor.is_string()
                && !cursor.is_null()
            {
                issues.push(invalid_input("string", "cursor", Some(cursor)));
            }
            if schema == PostSchema::Poll {
                match body.get("maxEvents") {
                    None => {}
                    Some(Value::Number(number)) => {
                        if let Some(message) =
                            number_message(number.as_f64().unwrap_or(f64::NAN), 1.0, Some(1000.0))
                        {
                            issues.push(json!({"field": "maxEvents", "message": message}));
                        }
                    }
                    other => issues.push(invalid_input("number", "maxEvents", other)),
                }
            }
            issues
        }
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

async fn post_server(mut request: Request, hosted: Option<Hosted>) -> Response {
    let Some((schema, not_found)) = post_route(request.uri().path()) else {
        return plain_not_found(request.headers());
    };
    let limit = if hosted.is_some() {
        1_048_576
    } else {
        POST_BODY_LIMIT
    };
    let bytes = match to_bytes(std::mem::take(request.body_mut()), limit).await {
        Ok(bytes) => bytes,
        Err(_) if hosted.is_some() => {
            return native_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error":"Request body too large"}),
                request.headers(),
            );
        }
        Err(_) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error": not_found}),
                request.headers(),
            );
        }
    };
    let is_json = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("application/json"));
    if hosted.is_some() && !is_json && !bytes.is_empty() {
        return native_json(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            json!({"error":"Content-Type must be application/json"}),
            request.headers(),
        );
    }
    let has_json_body = is_json
        && String::from_utf8_lossy(&bytes)
            .chars()
            .any(|character| !factory_js_text::is_whitespace(character));
    let body = if has_json_body {
        if let Some(message) = factory_js_text::json_parse_error(&bytes) {
            return native_raw_json(
                StatusCode::BAD_REQUEST,
                format!(
                    r#"{{"error":"Invalid request body","issues":[{{"field":"body","message":{}}}]}}"#,
                    factory_js_text::json_string_literal(&message)
                ),
                request.headers(),
            );
        }
        let text = String::from_utf8_lossy(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes));
        match serde_json::from_str::<Value>(&text) {
            Ok(body) => Some(body),
            Err(error) => {
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({
                        "error": "Invalid request body",
                        "issues": [{"field": "body", "message": error.to_string()}],
                    }),
                    request.headers(),
                );
            }
        }
    } else {
        None
    };
    if let Some(body) = body.as_ref() {
        if schema != PostSchema::None && !body.is_object() {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({
                    "error": "Invalid request body",
                    "issues": [invalid_input("object", "root", Some(body))],
                }),
                request.headers(),
            );
        }
        let issues = schema_issues(schema, body);
        if !issues.is_empty() {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid request body", "issues": issues}),
                request.headers(),
            );
        }
    } else {
        let empty_object = json!({});
        let issues = schema_issues(schema, &empty_object);
        if !issues.is_empty() {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid request body", "issues": issues}),
                request.headers(),
            );
        }
    }
    if let Some(server) = hosted {
        return server.post(request, body.as_ref()).await;
    }
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": not_found}),
        request.headers(),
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
    let hosted = match Hosted::resolve(&request) {
        Ok(hosted) => hosted,
        Err(response) => return response,
    };
    let method = request.method().clone();
    if let Some(server) = &hosted {
        match server.route(&request) {
            "mcp" => return server.transport(request).await,
            "sse" => return server.no_sse(request.headers()),
            "messages" if method == Method::POST => return server.no_sse(request.headers()),
            _ => {}
        }
    }
    if method != Method::GET && method != Method::HEAD {
        if let Some(response) = transport_not_found(request.uri().path(), request.headers()) {
            return response;
        }
        if method == Method::POST {
            return post_server(request, hosted).await;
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
            "0.3" | "1.0" => {
                let Some(storage) = request.extensions().get::<super::ProjectReads>() else {
                    return native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"Internal Server Error"}),
                        request.headers(),
                    );
                };
                serve_agent_card(
                    id,
                    storage,
                    public_origin(&request),
                    request.headers(),
                    version == "1.0",
                )
                .await
            }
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
    if path == "/api/mcp/builtin" {
        return native_json(
            StatusCode::OK,
            super::builtin_mcp::descriptor(&request),
            request.headers(),
        );
    }
    if path == "/api/mcp/v0/servers" {
        return list_servers(&request, hosted.as_ref());
    }
    if let Some(id) = path
        .strip_prefix("/api/mcp/v0/servers/")
        .filter(|id| !id.is_empty() && !id.contains('/'))
    {
        if let Some(error) = server_detail_query_error(&request) {
            return native_json(StatusCode::BAD_REQUEST, error, request.headers());
        }
        if let Some(server) = hosted {
            return server.detail(&request);
        }
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": format!("MCP server with ID '{id}' not found")}),
            request.headers(),
        );
    }
    let is_tasks_list = path
        .strip_prefix("/api/mcp/")
        .and_then(|suffix| suffix.strip_suffix("/tasks"))
        .is_some_and(|id| !id.is_empty() && !id.contains('/'));
    if is_tasks_list && let Some(error) = tasks_query_error(&request) {
        return native_json(StatusCode::BAD_REQUEST, error, request.headers());
    }
    if let Some(server) = hosted
        && let Some(response) = server.get(&request)
    {
        return response;
    }
    if let Some(response) = server_scoped_not_found(path, request.headers()) {
        return response;
    }
    if let Some(response) = transport_not_found(path, request.headers()) {
        return response;
    }
    plain_not_found(request.headers())
}
