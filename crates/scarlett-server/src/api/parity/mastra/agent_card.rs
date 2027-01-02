use axum::{
    Json, Router,
    extract::{Extension, Path, Request},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use chrono::Utc;
use serde_json::{Value, json};

use crate::units::{
    ProjectReads,
    parity::{ApiError, ApiPrincipal, ProjectScope},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProtocolVersion {
    V03,
    V1,
}

pub(crate) fn routes() -> Router {
    Router::new().route(
        "/api/.well-known/{agent_id}/agent-card.json",
        get(agent_card),
    )
}

async fn agent_card(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    let principal = match ApiPrincipal::resolve(&storage.pool, &request, Utc::now()).await {
        Ok(principal) => principal,
        Err(error) => return card_response(error.status(), error.encode_mastra()),
    };
    let requested_project = match request.headers().get(ProjectScope::HEADER) {
        Some(value) => match value.to_str() {
            Ok(value) => Some(value),
            Err(_) => {
                return card_response(
                    StatusCode::NOT_FOUND,
                    ApiError::not_found("Project not found.").encode_mastra(),
                );
            }
        },
        None => None,
    };
    if let Err(error) = ProjectScope::resolve(&storage.pool, &principal, requested_project).await {
        return card_response(error.status(), error.encode_mastra());
    }
    let version = match protocol_version(request.headers()) {
        Ok(version) => version,
        Err(error) => {
            return card_response(
                StatusCode::BAD_REQUEST,
                Json(json!({"jsonrpc":"2.0","id":null,"error":error})).into_response(),
            );
        }
    };
    if agent_id.is_empty() {
        return card_response(
            StatusCode::BAD_REQUEST,
            ApiError::bad_request("Agent ID is required").encode_mastra(),
        );
    }
    if agent_id.len() > 256 {
        return card_response(
            StatusCode::NOT_FOUND,
            ApiError::not_found(format!("Agent with id {agent_id} not found")).encode_mastra(),
        );
    }
    let Some(agent) = built_in_agent(&agent_id) else {
        return card_response(
            StatusCode::NOT_FOUND,
            ApiError::not_found(format!("Agent with id {agent_id} not found")).encode_mastra(),
        );
    };
    let origin = crate::units::factory_public_origin::trusted_origin(request.headers());
    let url = origin.map_or_else(
        || format!("/api/a2a/{agent_id}"),
        |origin| format!("{origin}/api/a2a/{agent_id}"),
    );
    card_response(
        StatusCode::OK,
        Json(make_card(&agent, &agent_id, url, version)).into_response(),
    )
}

fn built_in_agent(agent_id: &str) -> Option<Value> {
    crate::units::factory_scarlett_api_agents::rendered_agent("agentDetails", agent_id)
}

fn protocol_version(headers: &axum::http::HeaderMap) -> Result<ProtocolVersion, Value> {
    let Some(value) = headers.get("a2a-version") else {
        return Ok(ProtocolVersion::V03);
    };
    let value = value.to_str().unwrap_or_default().trim();
    match value {
        "" | "0.3" => Ok(ProtocolVersion::V03),
        "1.0" => Ok(ProtocolVersion::V1),
        _ => Err(json!({
            "code": -32009,
            "message": format!("Version not supported: {value}"),
            "data": {"version": value}
        })),
    }
}

fn card_response(status: StatusCode, mut response: Response) -> Response {
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(header::VARY, HeaderValue::from_static("A2A-Version"));
    response
}

fn make_card(agent: &Value, agent_id: &str, url: String, version: ProtocolVersion) -> Value {
    let description = agent
        .get("instructions")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let skills = agent
        .get("tools")
        .and_then(Value::as_object)
        .map(|tools| {
            tools
                .iter()
                .map(|(key, tool)| {
                    let id = tool
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or(key.as_str());
                    let description = tool
                        .get("description")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("Tool: {id}"));
                    json!({
                        "id": id,
                        "name": id,
                        "description": description,
                        "tags": ["tool"]
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if version == ProtocolVersion::V1 {
        return json!({
            "name": agent_id,
            "description": description,
            "provider": {"organization":"Mastra","url":"https://mastra.ai"},
            "version": "1.0",
            "supportedInterfaces": [
                {"url":url,"protocolBinding":"JSONRPC","protocolVersion":"0.3"},
                {"url":url,"protocolBinding":"JSONRPC","protocolVersion":"1.0"}
            ],
            "capabilities": {
                "streaming":false,
                "pushNotifications":false,
                "extensions":[],
                "extendedAgentCard":false
            },
            "defaultInputModes":["text/plain"],
            "defaultOutputModes":["text/plain"],
            "skills":skills
        });
    }
    json!({
        "name": agent_id,
        "description": description,
        "url": url,
        "provider": {"organization":"Mastra","url":"https://mastra.ai"},
        "version": "1.0",
        "protocolVersion":"0.3.0",
        "additionalInterfaces":[],
        "supportsAuthenticatedExtendedCard":false,
        "security":[],
        "securitySchemes":{},
        "capabilities": {
            "streaming":false,
            "pushNotifications":false,
            "stateTransitionHistory":false,
            "extensions":[]
        },
        "defaultInputModes":["text/plain"],
        "defaultOutputModes":["text/plain"],
        "skills":skills
    })
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, HeaderValue};
    use serde_json::json;

    use super::{ProtocolVersion, built_in_agent, make_card, protocol_version};

    #[test]
    fn protocol_versions_are_strict() {
        let mut headers = HeaderMap::new();
        assert_eq!(protocol_version(&headers).ok(), Some(ProtocolVersion::V03));
        headers.insert("a2a-version", HeaderValue::from_static(" 0.3 "));
        assert_eq!(protocol_version(&headers).ok(), Some(ProtocolVersion::V03));
        headers.insert("a2a-version", HeaderValue::from_static("1.0"));
        assert_eq!(protocol_version(&headers).ok(), Some(ProtocolVersion::V1));
        headers.insert("a2a-version", HeaderValue::from_static("2.0"));
        assert_eq!(protocol_version(&headers).unwrap_err()["code"], -32009);
    }

    #[test]
    fn built_in_card_does_not_advertise_deferred_execution() {
        let agent = built_in_agent("code-agent").unwrap_or_else(|| panic!("code agent"));
        let card = make_card(
            &agent,
            "code-agent",
            "/api/a2a/code-agent".to_owned(),
            ProtocolVersion::V03,
        );
        assert_eq!(card["name"], "code-agent");
        assert_eq!(card["capabilities"]["streaming"], false);
        assert_eq!(card["capabilities"]["pushNotifications"], false);
        assert!(
            card["skills"]
                .as_array()
                .is_some_and(|skills| !skills.is_empty())
        );
        assert!(built_in_agent("stored-agent").is_none());
    }

    #[test]
    fn v1_card_has_two_interfaces_and_no_legacy_url() {
        let agent = json!({"instructions":"test instructions","tools":{}});
        let card = make_card(
            &agent,
            "code-agent",
            "http://localhost:4111/api/a2a/code-agent".to_owned(),
            ProtocolVersion::V1,
        );
        assert!(card.get("url").is_none());
        assert!(card.get("protocolVersion").is_none());
        assert_eq!(
            card["supportedInterfaces"].as_array().map(Vec::len),
            Some(2)
        );
        assert_eq!(card["supportedInterfaces"][1]["protocolVersion"], "1.0");
    }
}
