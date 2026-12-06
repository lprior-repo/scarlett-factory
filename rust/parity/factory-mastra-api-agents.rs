//! Contract sources: `agents-BahA1CGQ.js:1073-1240`, `tools-B7fo5-OU.js:103-180`,
//! `tools-B7fo5-OU.js:230-255`, `agents-BahA1CGQ.js:3567-3604`,
//! `plans-Bd8sjRNg.js:18-53`, `agents-F3VR5Dkn.js:287-325,421-445`.
//! Voice fallback/error: `agents-F3VR5Dkn.js:297-312,431-444`,
//! `@mastra/code-sdk/dist/agents/model.js:371-374`; auth: `@mastra/factory/dist/local-auth.js:8-27`,
//! `@mastra/factory/dist/auth.js:657-684`.
//! Native, side-effect-free Mastra agent and tool registry reads.

use axum::extract::{Path, Request, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

use super::{Original, local_mutation_request, native_json, original};

const REGISTRY: &str = include_str!("factory-mastra-registry.json");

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
