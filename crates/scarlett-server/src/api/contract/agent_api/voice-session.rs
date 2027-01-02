use super::{
    Extension, HeaderMap, Method, Path, ProjectReads, Request, Response, StatusCode,
    PROJECT_HEADER, agent_not_found, authorize, internal_error, json, native_json, project_scope,
    request_gate, stored_agent,
};
use axum::{
    extract::{FromRequestParts, ws::WebSocketUpgrade},
    response::IntoResponse,
};
use crate::units::{
    contract::{Family, Operation, ProjectScope, State},
    web_voice::agent_live,
};

pub(super) const PATH: &str = "/api/agents/{agent_id}/voice/session";

pub(crate) const OPERATION: Operation = Operation {
    family: Family::AgentApi,
    operation: "connectAgentVoice",
    method: "GET",
    path: PATH,
    slice: "voice-session",
    state: State::ExistingSurface,
    public: false,
    body_limit: 0,
};

pub(super) async fn upgrade(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    match admit(&storage, &agent_id, request).await {
        Ok(response) | Err(response) => response,
    }
}

pub(crate) fn origin_refusal(request: &Request) -> Option<Response> {
    (request.method() == Method::GET
        && crate::units::contract::path_matches(PATH, request.uri().path())
        && !crate::units::run_api::terminal::origin_allowed(request.headers()))
        .then(|| native_json(StatusCode::FORBIDDEN, json!({"error":"WebSocket origin is not allowed"}), request.headers()))
}

async fn admit(storage: &ProjectReads, agent_id: &str, request: Request) -> Result<Response, Response> {
    if let Some(response) = origin_refusal(&request) {
        return Err(response);
    }
    if request.method() != Method::GET {
        return Err(request_gate::not_found(&request));
    }
    let (mut headers, auth): (HeaderMap, _) = authorize(&request)?;
    let verified = request.extensions().get::<ProjectScope>().ok_or_else(|| {
        native_json(StatusCode::UNAUTHORIZED, json!({"error":"unauthorized"}), &headers)
    })?;
    let project = axum::http::HeaderValue::from_str(&verified.project_id().to_string())
        .map_err(|_| internal_error(&headers))?;
    headers.insert(PROJECT_HEADER, project);
    let scope = project_scope(storage, &headers, &auth).await?;
    let agent = match crate::units::agents::rendered_agent("agents", agent_id) {
        Some(agent) => agent,
        None => stored_agent(storage, agent_id, &scope.stored).await
            .map_err(|_| internal_error(&headers))?
            .ok_or_else(|| agent_not_found(agent_id, &headers))?,
    };
    let (mut parts, _) = request.into_parts();
    let upgrade = WebSocketUpgrade::from_request_parts(&mut parts, &()).await
        .map_err(IntoResponse::into_response)?;
    let instructions = agent["instructions"].as_str().map_or_else(String::new, str::to_owned);
    Ok(agent_live::connect(storage, &scope.voice, &headers, upgrade, instructions).await)
}
