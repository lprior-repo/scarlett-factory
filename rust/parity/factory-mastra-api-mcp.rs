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
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};

use super::{Original, factory_health, local_auth_host, native_json, original};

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
    let Some(registry) = super::factory_mastra_api_agents::registry() else {
        eprintln!("Mastra registry snapshot invalid");
        return a2a_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Agent registry unavailable"}),
            request.headers(),
        );
    };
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

fn pagination_error(request: &Request) -> Option<serde_json::Value> {
    let query = request.uri().query()?;
    form_urlencoded::parse(query.as_bytes()).find_map(|(key, value)| {
        if !matches!(key.as_ref(), "page" | "perPage" | "offset" | "limit") {
            return None;
        }
        let Ok(number) = value.parse::<f64>() else {
            return Some(json!({"error":"Invalid query parameters","issues":[{"field":key,"message":"Invalid input: expected number, received NaN"}]}));
        };
        let message = if number.fract() != 0.0 {
            "Invalid input: expected int, received float"
        } else if number < 0.0 {
            "Too small: expected number to be >=0"
        } else {
            return None;
        };
        Some(json!({"error":"Invalid query parameters","issues":[{"field":key,"message":message}]}))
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

pub(super) async fn handle(State(original_state): State<Original>, request: Request) -> Response {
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
    if request.method() != Method::GET {
        // MCP transport: POST /api/mcp/{server_id}/mcp
        if let Some(response) = transport_not_found(request.uri().path(), request.headers()) {
            return response;
        }
        return original::proxy(State(original_state), request).await;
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
    if let Some(response) = server_scoped_not_found(path, request.headers()) {
        return response;
    }
    if let Some(response) = transport_not_found(path, request.headers()) {
        return response;
    }
    original::proxy(State(original_state), request).await
}
