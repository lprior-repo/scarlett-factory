#![forbid(unsafe_code)]

use axum::body::to_bytes;
use axum::extract::{Path, Request};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::Response;
use axum::routing::any;
use axum::{Extension, Router};
use serde_json::{Map, Value, json};

use crate::units::factory_scarlett_api_agents::{
    agent_is_registered, agent_not_found, json_type_name, malformed_json,
    optional_string_schema_issue, root_not_expected, root_not_object, route_gate_failure,
    string_schema_issue,
};
use crate::units::factory_web_voice::{
    MAX_TRANSCRIBE_AUDIO_BYTES, Scope,
    agent::{self, Action, Recording},
    internal_error, too_long,
};
use crate::units::{
    Original, ProjectReads, factory_projects, factory_request_auth, factory_request_gate,
    factory_scarlett_api_agent_generate, factory_scarlett_api_stored_agents, native_json,
    parity::mastra::stored_scope::StoredScope,
};

const JSON_BODY_LIMIT: usize = 1_048_576;
const MULTIPART_OVERHEAD: usize = 65_536;
pub(crate) const LISTEN_BODY_LIMIT: usize = MAX_TRANSCRIBE_AUDIO_BYTES + MULTIPART_OVERHEAD;
const PROJECT_HEADER: &str = "x-scarlett-project";

pub(crate) fn router() -> Router<Original> {
    Router::new()
        .route("/api/agents/{agent_id}/voice/listener", any(get_listener))
        .route("/api/agents/{agent_id}/voice/speakers", any(get_speakers))
        .route("/api/agents/{agent_id}/speakers", any(get_speakers))
        .route("/api/agents/{agent_id}/voice/speak", any(speak))
        .route("/api/agents/{agent_id}/speak", any(speak))
        .route("/api/agents/{agent_id}/voice/listen", any(listen))
        .route("/api/agents/{agent_id}/listen", any(listen))
}

async fn get_speakers(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    read(&storage, &agent_id, request, Action::Speakers).await
}

async fn get_listener(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    read(&storage, &agent_id, request, Action::Listener).await
}

async fn read(
    storage: &ProjectReads,
    agent_id: &str,
    request: Request,
    action: Action,
) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let (headers, auth) = match authorize(&request) {
        Ok(authorized) => authorized,
        Err(response) => return response,
    };
    match authorize_with_auth(storage, agent_id, headers.clone(), auth).await {
        Ok(scope) => agent::execute(storage, &scope.voice, &headers, action).await,
        Err(response) => response,
    }
}

async fn speak(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    if let Some(response) = post_gate(&request) {
        return response;
    }
    let (headers, auth) = match authorize(&request) {
        Ok(authorized) => authorized,
        Err(response) => return response,
    };
    let scope = match authorize_with_auth(&storage, &agent_id, headers.clone(), auth).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let body = match read_body(request, &headers, speak_issues).await {
        Ok(body) => body.fields,
        Err(response) => return response,
    };
    if body.get("text").and_then(Value::as_str) == Some("") {
        return bad_request("text is required", &headers);
    }
    agent::execute(&storage, &scope.voice, &headers, Action::Speak(body)).await
}

async fn listen(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    if let Some(response) = post_gate(&request) {
        return response;
    }
    let (headers, auth) = match authorize(&request) {
        Ok(authorized) => authorized,
        Err(response) => return response,
    };
    let scope = match authorize_with_auth(&storage, &agent_id, headers.clone(), auth).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let recording = match read_body(request, &headers, listen_issues).await {
        Ok(recording) => recording,
        Err(response) => return response,
    };
    if recording.fields.get("audio").is_none_or(is_falsy) {
        return bad_request("Audio data is required", &headers);
    }
    agent::execute(&storage, &scope.voice, &headers, Action::Listen(recording)).await
}

struct VoiceScope {
    voice: Scope,
    stored: StoredScope,
}

fn authorize(
    request: &Request,
) -> Result<(HeaderMap, factory_request_auth::RequestAuth), Response> {
    let headers = request.headers().clone();
    let auth = factory_request_auth::resolve_request_auth(request).map_err(|_| {
        native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            &headers,
        )
    })?;
    Ok((headers, auth))
}

async fn authorize_with_auth(
    storage: &ProjectReads,
    agent_id: &str,
    headers: HeaderMap,
    auth: factory_request_auth::RequestAuth,
) -> Result<VoiceScope, Response> {
    let scope = project_scope(storage, &headers, &auth).await?;
    let found = agent_is_registered(agent_id)
        || stored_agent_visible(storage, agent_id, &scope.stored)
            .await
            .map_err(|_| internal_error(&headers))?;
    found
        .then_some(scope)
        .ok_or_else(|| agent_not_found(agent_id, &headers))
}

async fn project_scope(
    storage: &ProjectReads,
    headers: &HeaderMap,
    auth: &factory_request_auth::RequestAuth,
) -> Result<VoiceScope, Response> {
    let missing = || {
        native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found.", "code": "project_not_found"}),
            headers,
        )
    };
    let mut values = headers.get_all(PROJECT_HEADER).iter();
    let Some(id) = values.next().filter(|id| !id.is_empty()) else {
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Select a project with X-Scarlett-Project.", "code": "project_required"}),
            headers,
        ));
    };
    let id = id
        .to_str()
        .ok()
        .filter(|_| values.next().is_none())
        .ok_or_else(missing)?;
    let project = factory_projects::get(&storage.pool, &auth.org_id, id)
        .await
        .map_err(|_| internal_error(headers))?
        .ok_or_else(missing)?;
    let voice = Scope::for_project(&project["project"], auth).ok_or_else(missing)?;
    let project_id = project["project"]["id"]
        .as_str()
        .and_then(|id| uuid::Uuid::parse_str(id).ok())
        .ok_or_else(missing)?;
    let stored = StoredScope::new(auth.org_id.as_str(), project_id, auth.user_id.as_str());
    Ok(VoiceScope { voice, stored })
}

async fn stored_agent_visible(
    storage: &ProjectReads,
    id: &str,
    scope: &StoredScope,
) -> Result<bool, sqlx::Error> {
    let agent = factory_scarlett_api_stored_agents::get_resolved_in(
        &storage.pool,
        Some(scope),
        id,
        "published",
    )
    .await?;
    Ok(agent.is_some_and(|agent| {
        agent["status"] == "published"
            && factory_scarlett_api_agent_generate::visible(
                agent["authorId"].as_str(),
                agent["visibility"].as_str(),
                scope.user_id(),
            )
    }))
}

fn bad_request(message: &str, headers: &HeaderMap) -> Response {
    native_json(StatusCode::BAD_REQUEST, json!({"error": message}), headers)
}

fn invalid_body(message: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid request body", "issues": [{"field": "body", "message": message}]}),
        headers,
    )
}

fn post_gate(request: &Request) -> Option<Response> {
    if !factory_request_gate::local_request(request) {
        return Some(native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        ));
    }
    if *request.method() != Method::POST {
        return Some(factory_request_gate::not_found(request));
    }
    None
}

async fn read_body(
    request: Request,
    headers: &HeaderMap,
    issues: fn(&Map<String, Value>) -> Vec<Value>,
) -> Result<Recording, Response> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let body = if content_type.contains("multipart/form-data") {
        read_form(request, content_type, headers).await?
    } else if content_type.contains("application/json") {
        Recording {
            fields: read_json(request, headers).await?,
            file: None,
        }
    } else {
        return Err(root_not_expected("undefined", headers));
    };
    let issues = issues(&body.fields);
    if issues.is_empty() {
        Ok(body)
    } else {
        Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": issues}),
            headers,
        ))
    }
}

async fn read_json(request: Request, headers: &HeaderMap) -> Result<Map<String, Value>, Response> {
    let bytes = to_bytes(request.into_body(), JSON_BODY_LIMIT)
        .await
        .map_err(|_| invalid_body("Invalid request body", headers))?;
    if bytes.trim_ascii().is_empty() {
        return Err(root_not_expected("undefined", headers));
    }
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(object)) => Ok(object),
        Ok(other) => Err(root_not_object(&other, headers)),
        Err(error) => Err(malformed_json(&bytes, &error, headers)),
    }
}

async fn read_form(
    request: Request,
    content_type: &str,
    headers: &HeaderMap,
) -> Result<Recording, Response> {
    let invalid = |_: multer::Error| invalid_body("Failed to parse multipart form data", headers);
    let boundary = multer::parse_boundary(content_type).map_err(invalid)?;
    let too_large = || {
        native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error": "Request body too large"}),
            headers,
        )
    };
    if request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok())
        .is_some_and(|size| size > LISTEN_BODY_LIMIT)
    {
        return Err(too_large());
    }
    let bytes = to_bytes(request.into_body(), LISTEN_BODY_LIMIT)
        .await
        .map_err(|_| too_large())?;
    let stream = futures_util::stream::once(async move {
        Ok::<_, std::convert::Infallible>(bytes)
    });
    let mut form = multer::Multipart::new(stream, boundary);
    let mut fields = Map::new();
    let mut file = None;
    while let Some(field) = form.next_field().await.map_err(invalid)? {
        let Some(name) = field.name().map(str::to_owned) else {
            continue;
        };
        let is_file = field.file_name().is_some();
        let bytes = field.bytes().await.map_err(invalid)?;
        let audio = name == "audio";
        if is_file && bytes.len() > MAX_TRANSCRIBE_AUDIO_BYTES {
            return Err(too_long(headers));
        }
        let value = if is_file {
            json!({"type": "Buffer"})
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        if audio {
            file = is_file.then_some(bytes);
        }
        fields.insert(name, value);
    }
    Ok(Recording { fields, file })
}

fn speak_issues(body: &Map<String, Value>) -> Vec<Value> {
    let mut issues = Vec::new();
    issues.extend(string_schema_issue("text", body.get("text")));
    issues.extend(optional_string_schema_issue(
        "speakerId",
        body.get("speakerId"),
    ));
    match body.get("options") {
        None => {}
        Some(Value::Object(options)) => issues.extend(optional_string_schema_issue(
            "options.speaker",
            options.get("speaker"),
        )),
        Some(other) => issues.push(json!({
            "field": "options",
            "message": format!(
                "Invalid input: expected object, received {}",
                json_type_name(Some(other))
            ),
        })),
    }
    issues
}

fn listen_issues(body: &Map<String, Value>) -> Vec<Value> {
    let mut issues = Vec::new();
    if !body.contains_key("audio") {
        issues.push(json!({
            "field": "audio",
            "message": "Invalid input: expected nonoptional, received undefined",
        }));
    }
    match body.get("options") {
        None | Some(Value::Object(_)) => {}
        Some(other) => issues.push(json!({
            "field": "options",
            "message": format!(
                "Invalid input: expected record, received {}",
                json_type_name(Some(other))
            ),
        })),
    }
    issues
}

fn is_falsy(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(flag) => !flag,
        Value::Number(number) => number.as_f64() == Some(0.0),
        Value::String(text) => text.is_empty(),
        Value::Array(_) | Value::Object(_) => false,
    }
}
