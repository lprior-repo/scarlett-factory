//! Contract sources: `agents-BahA1CGQ.js:1073-1240`, `tools-B7fo5-OU.js:103-180`,
//! `tools-B7fo5-OU.js:230-255`, `agents-BahA1CGQ.js:3567-3604`,
//! `plans-Bd8sjRNg.js:18-53`, `agents-F3VR5Dkn.js:287-325,421-445,921-924`,
//! `agents-BahA1CGQ.js:3466-3509`.
//! Agent execution body: `agents-F3VR5Dkn.js:708-751,245-247`.
//! Tool execution: `tools-B7fo5-OU.js:183-227`; pure agent listing:
//! `@mastra/code-sdk/dist/tools/workflows/list-available-agents.js:9-26`.
//! Tool truthiness validation: `utils-D3t571cY.js:85-91`.
//! Voice fallback/error: `agents-F3VR5Dkn.js:297-312,431-444`,
//! `@mastra/code-sdk/dist/agents/model.js:371-374`; auth: `@mastra/factory/dist/local-auth.js:8-27`,
//! `@mastra/factory/dist/auth.js:657-684`.
//! Native, side-effect-free Mastra agent/tool registry reads and local catalog execution.

use axum::extract::{Path, Request, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

use super::{Original, local_mutation_request, native_json, original};

const REGISTRY: &str = include_str!("factory-mastra-registry.json");
const PROVIDERS_RESPONSE: &str = include_str!("factory-mastra-api-agents-providers.json");

fn registry() -> Option<Value> {
    serde_json::from_str(REGISTRY).ok()
}

fn not_found(message: String, request: &Request) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": message}),
        request.headers(),
    )
}
fn local_auth_failure(request: &Request) -> Option<Response> {
    if request.method() != Method::GET
        || request.uri().authority().is_some()
        || request
            .headers()
            .contains_key(axum::http::header::AUTHORIZATION)
        || local_mutation_request(request)
    {
        return None;
    }
    Some(native_json(
        StatusCode::UNAUTHORIZED,
        json!({"error": "unauthorized"}),
        request.headers(),
    ))
}

fn string_schema_issue(field: &str, value: Option<&Value>) -> Option<Value> {
    let received = match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => return None,
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    };
    Some(json!({
        "field": field,
        "message": format!("Invalid input: expected string, received {received}")
    }))
}

#[allow(dead_code)] // Used by the parallel StoredResourcesApi generate/stream routes.
pub(super) async fn validate_agent_execution_body(
    request: Request,
) -> Result<(Request, Value), Response> {
    let (parts, body) = request.into_parts();
    let headers = parts.headers.clone();
    let bytes = axum::body::to_bytes(body, 1_048_576).await.map_err(|_| {
        native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": [{"field": "body", "message": "Invalid request body"}]}),
            &headers,
        )
    })?;
    let request = Request::from_parts(parts, axum::body::Body::from(bytes.clone()));
    let payload = if bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice::<Value>(&bytes).map_err(|_| {
            native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid request body", "issues": [{"field": "body", "message": "Invalid JSON"}]}),
                request.headers(),
            )
        })?
    };
    let Some(object) = payload.as_object() else {
        let received = match payload {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        };
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": [{"field": "root", "message": format!("Invalid input: expected object, received {received}")}]}),
            request.headers(),
        ));
    };
    let Some(messages) = object.get("messages") else {
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": [{"field": "messages", "message": "Invalid input"}]}),
            request.headers(),
        ));
    };
    if !messages.is_string() && !messages.is_array() {
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": [{"field": "messages", "message": "Invalid input"}]}),
            request.headers(),
        ));
    }
    if messages.as_str() == Some("") {
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "messages is required"}),
            request.headers(),
        ));
    }
    Ok((request, payload))
}

pub(super) async fn list_agents(State(original): State<Original>, request: Request) -> Response {
    if let Some(response) = local_auth_failure(&request) {
        return response;
    }
    if request.method() != Method::GET || !local_mutation_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Some(agents) = registry().and_then(|value| {
        let key = if request
            .uri()
            .query()
            .is_some_and(|query| query.split('&').any(|item| item == "partial=true"))
        {
            "partialAgents"
        } else {
            "agents"
        };
        value.get(key).cloned()
    }) else {
        return original::proxy(State(original), request).await;
    };
    native_json(StatusCode::OK, agents, request.headers())
}
/// Mirrors `agents-BahA1CGQ.js:1476-1540` with a captured shipped route response.
pub(super) async fn list_agent_providers(
    State(original): State<Original>,
    request: Request,
) -> Response {
    if let Some(response) = local_auth_failure(&request) {
        return response;
    }
    if request.method() != Method::GET || !local_mutation_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Some(providers_response) = serde_json::from_str::<Value>(PROVIDERS_RESPONSE).ok() else {
        return original::proxy(State(original), request).await;
    };
    native_json(StatusCode::OK, providers_response, request.headers())
}

/// Validates the enhancer body and returns Scarlett's missing-controller model-selection failure.
pub(super) async fn enhance_instructions(
    State(original): State<Original>,
    Path(_agent_id): Path<String>,
    request: Request,
) -> Response {
    if request.method() != Method::POST || !local_mutation_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let (parts, body) = request.into_parts();
    let bytes = match axum::body::to_bytes(body, 1_048_576).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid request body", "issues": [{"field": "body", "message": "Invalid request body"}]}),
                &parts.headers,
            );
        }
    };
    let request = Request::from_parts(parts, axum::body::Body::from(bytes.clone()));
    let payload = if bytes.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(payload) => payload,
            Err(_) => return original::proxy(State(original), request).await,
        }
    };
    let Some(object) = payload.as_object() else {
        let received = match payload {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        };
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": [{"field": "root", "message": format!("Invalid input: expected object, received {received}")}]}),
            request.headers(),
        );
    };
    let issues = ["instructions", "comment"]
        .into_iter()
        .filter_map(|field| string_schema_issue(field, object.get(field)))
        .collect::<Vec<_>>();
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": issues}),
            request.headers(),
        );
    }
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "No model available: this run started without a controller session context, so no model selection could be resolved."}),
        request.headers(),
    )
}

pub(super) async fn execute_tool(
    State(original): State<Original>,
    Path(tool_id): Path<String>,
    request: Request,
) -> Response {
    if request.method() != Method::POST || !local_mutation_request(&request) {
        return original::proxy(State(original), request).await;
    }
    if tool_id != "list-available-agents" {
        return original::proxy(State(original), request).await;
    }
    let (parts, body) = request.into_parts();
    let bytes = match axum::body::to_bytes(body, 1_048_576).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid request body", "issues": [{"field": "body", "message": "Invalid request body"}]}),
                &parts.headers,
            );
        }
    };
    let request = Request::from_parts(parts, axum::body::Body::from(bytes.clone()));
    let payload = if bytes.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(payload) => payload,
            Err(_) => return original::proxy(State(original), request).await,
        }
    };
    let Some(object) = payload.as_object() else {
        return original::proxy(State(original), request).await;
    };
    let Some(data) = object.get("data") else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": [{"field": "data", "message": "data is required"}]}),
            request.headers(),
        );
    };
    if data.is_null()
        || data.as_bool() == Some(false)
        || data.as_str() == Some("")
        || data.as_f64() == Some(0.0)
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Argument \"data\" is required"}),
            request.headers(),
        );
    }
    let Some(agents) = registry()
        .and_then(|value| value.get("agents").cloned())
        .and_then(|value| value.as_object().cloned())
    else {
        return original::proxy(State(original), request).await;
    };
    let agents = agents
        .iter()
        .filter(|(id, _)| id.as_str() != "workflow-builder")
        .map(|(id, _)| {
            json!({
                "id": id,
                "outputShape": "Default: { text: string }. An entry-level outputSchema produces that schema instead."
            })
        })
        .collect::<Vec<_>>();
    native_json(StatusCode::OK, json!({"agents": agents}), request.headers())
}

pub(super) async fn get_agent(
    State(original): State<Original>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    if let Some(response) = local_auth_failure(&request) {
        return response;
    }
    if request.method() != Method::GET || !local_mutation_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Some(agent) = registry().and_then(|value| {
        value
            .get("agentDetails")
            .and_then(|agents| agents.get(&agent_id))
            .cloned()
    }) else {
        return not_found(format!("Agent with id {agent_id} not found"), &request);
    };
    native_json(StatusCode::OK, agent, request.headers())
}

pub(super) async fn list_tools(State(original): State<Original>, request: Request) -> Response {
    if let Some(response) = local_auth_failure(&request) {
        return response;
    }
    if request.method() != Method::GET || !local_mutation_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Some(tools) = registry().and_then(|value| value.get("tools").cloned()) else {
        return original::proxy(State(original), request).await;
    };
    native_json(StatusCode::OK, tools, request.headers())
}

pub(super) async fn get_tool(
    State(original): State<Original>,
    Path(tool_id): Path<String>,
    request: Request,
) -> Response {
    if let Some(response) = local_auth_failure(&request) {
        return response;
    }
    if request.method() != Method::GET || !local_mutation_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Some(tool) = registry().and_then(|value| {
        value
            .get("toolDetails")
            .and_then(|tools| tools.get(&tool_id))
            .cloned()
    }) else {
        return not_found("Tool not found".to_owned(), &request);
    };
    native_json(StatusCode::OK, tool, request.headers())
}

pub(super) async fn get_agent_tool(
    State(original): State<Original>,
    Path((agent_id, tool_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    if let Some(response) = local_auth_failure(&request) {
        return response;
    }
    if request.method() != Method::GET || !local_mutation_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Some(agent) = registry().and_then(|value| {
        value
            .get("agentDetails")
            .and_then(|agents| agents.get(&agent_id))
            .cloned()
    }) else {
        return not_found(format!("Agent with id {agent_id} not found"), &request);
    };
    let Some(tool) = agent
        .get("tools")
        .and_then(Value::as_object)
        .and_then(|tools| {
            tools
                .values()
                .find(|tool| tool.get("id").and_then(Value::as_str) == Some(tool_id.as_str()))
        })
    else {
        return not_found("Tool not found".to_owned(), &request);
    };
    native_json(StatusCode::OK, tool.clone(), request.headers())
}

pub(super) async fn get_agent_skill(
    State(original): State<Original>,
    Path((agent_id, skill_name)): Path<(String, String)>,
    request: Request,
) -> Response {
    if let Some(response) = local_auth_failure(&request) {
        return response;
    }
    if request.method() != Method::GET || !local_mutation_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Some(registry) = registry() else {
        return original::proxy(State(original), request).await;
    };
    if registry
        .get("agents")
        .and_then(|agents| agents.get(&agent_id))
        .is_none()
    {
        return not_found(format!("Agent with id {agent_id} not found"), &request);
    }
    let requested_path = super::query_pairs(&request).and_then(|pairs| {
        pairs
            .into_iter()
            .find_map(|(key, value)| (key == "path").then(|| value.into_owned()))
    });
    let identifier = requested_path.as_deref().unwrap_or(&skill_name);
    let Some(skill) = registry
        .get("agentSkills")
        .and_then(|skills| skills.get(&agent_id))
        .and_then(Value::as_object)
        .and_then(|skills| {
            skills.get(identifier).or_else(|| {
                skills
                    .values()
                    .find(|skill| skill.get("path").and_then(Value::as_str) == Some(identifier))
            })
        })
    else {
        return not_found(format!("Skill \"{identifier}\" not found"), &request);
    };
    native_json(StatusCode::OK, skill.clone(), request.headers())
}

pub(super) async fn get_agent_plan(
    State(original): State<Original>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    if let Some(response) = local_auth_failure(&request) {
        return response;
    }
    if request.method() != Method::GET || !local_mutation_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Some(registry) = registry() else {
        return original::proxy(State(original), request).await;
    };
    let Some(agent) = registry
        .get("agents")
        .and_then(|agents| agents.get(&agent_id))
    else {
        return not_found(format!("Agent with id {agent_id} not found"), &request);
    };
    // The installed plan route checks for submit_plan before validating the path or resolving the workspace.
    let has_plan_capability = agent
        .get("tools")
        .and_then(Value::as_object)
        .is_some_and(|tools| {
            tools
                .values()
                .any(|tool| tool.get("id").and_then(Value::as_str) == Some("submit_plan"))
        });
    if !has_plan_capability {
        return not_found("Plan capability not found".to_owned(), &request);
    }
    original::proxy(State(original), request).await
}

pub(super) async fn get_agent_speakers(
    State(original): State<Original>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    if let Some(response) = local_auth_failure(&request) {
        return response;
    }
    if request.method() != Method::GET || !local_mutation_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Some(registry) = registry() else {
        return original::proxy(State(original), request).await;
    };
    if registry
        .get("agents")
        .and_then(|agents| agents.get(&agent_id))
        .is_none()
    {
        return not_found(format!("Agent with id {agent_id} not found"), &request);
    }
    if registry
        .get("voiceConfigured")
        .and_then(|voices| voices.get(&agent_id))
        .and_then(Value::as_bool)
        == Some(true)
    {
        // Configured voice providers may call external services; preserve the original route for that branch.
        return original::proxy(State(original), request).await;
    }
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "No model available: this run started without a controller session context, so no model selection could be resolved."}),
        request.headers(),
    )
}

pub(super) async fn get_agent_listener(
    State(original): State<Original>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    if let Some(response) = local_auth_failure(&request) {
        return response;
    }
    if request.method() != Method::GET || !local_mutation_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Some(registry) = registry() else {
        return original::proxy(State(original), request).await;
    };
    if registry
        .get("agents")
        .and_then(|agents| agents.get(&agent_id))
        .is_none()
    {
        return not_found("Agent not found".to_owned(), &request);
    }
    if registry
        .get("voiceConfigured")
        .and_then(|voices| voices.get(&agent_id))
        .and_then(Value::as_bool)
        == Some(true)
    {
        return original::proxy(State(original), request).await;
    }
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "No model available: this run started without a controller session context, so no model selection could be resolved."}),
        request.headers(),
    )
}
