use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use uuid::Uuid;

use super::factory_mastra_api_agent_generate::execute_response_text;
pub(super) use super::factory_mastra_api_agent_generate::TextFormat;
use super::factory_mastra_api_auth::{
    BODY_LIMIT, parse_json_body, payload_too_large, received_type, root_object_error,
};
use super::factory_mastra_api_stored_agents::hono_param;
use super::{ProjectReads, native_json};

#[path = "factory-mastra-api-responses/agent.rs"]
mod agent;
#[path = "factory-mastra-api-responses/compose.rs"]
pub(super) mod compose;
#[path = "factory-mastra-api-responses/record.rs"]
mod record;
#[path = "factory-mastra-api-responses/request.rs"]
mod request;
#[path = "factory-mastra-api-responses/storage.rs"]
mod storage;
#[path = "factory-mastra-api-responses/schema.rs"]
mod schema;

use record::Record;
use request::Create;

const PREFIX: &str = "/api/v1/responses";
const ITEM_PREFIX: &str = "/api/v1/responses/";

struct Caller {
    resource: Option<String>,
}

impl Caller {
    fn from_request(request: &Request) -> Self {
        Self {
            resource: compose::resource(request.extensions()).map(str::to_owned),
        }
    }

    fn author(&self) -> &str {
        self.resource.as_deref().unwrap_or(compose::LOCAL_SCOPE)
    }
}

pub(super) async fn dispatch(request: Request, path: &str) -> Response {
    if path == PREFIX && request.method() == Method::POST {
        return create(request).await;
    }
    let headers = request.headers();
    let Some(id) = path.strip_prefix(ITEM_PREFIX).filter(|id| !id.is_empty() && !id.contains('/')) else {
        return error(StatusCode::NOT_FOUND, headers, "Not found");
    };
    let id = hono_param(id);
    if !matches!(*request.method(), Method::GET | Method::DELETE) {
        return not_found(headers, &id);
    }
    let Some(storage) = request.extensions().get::<ProjectReads>() else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, headers, "Internal Server Error");
    };
    let caller = Caller::from_request(&request);
    let result = if request.method() == Method::GET {
        storage::get(&storage.pool, &id, caller.author()).await
    } else {
        storage::delete(&storage.pool, &id, caller.author()).await
    };
    match result {
        Ok(Some(body)) => native_json(StatusCode::OK, body, headers),
        Ok(None) => not_found(headers, &id),
        Err(source) => storage_error(headers, &source),
    }
}

async fn create(request: Request) -> Response {
    let caller = Caller::from_request(&request);
    let pool = request.extensions().get::<ProjectReads>().map(|storage| storage.pool.clone());
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let bytes = match axum::body::to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => return payload_too_large(headers),
    };
    let body = match parse_json_body(headers, &bytes) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(body_object) = body.as_ref().and_then(Value::as_object) else {
        return root_object_error(headers, received_type(body.as_ref()));
    };
    let input = match Create::parse(body_object, headers) {
        Ok(input) => input,
        Err(response) => return response,
    };
    let Some(pool) = pool else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, headers, "Internal Server Error");
    };
    let result = execute(&pool, input, caller, headers, parts.uri.query()).await;
    match result {
        Ok(record) => native_json(StatusCode::OK, record.public(), headers),
        Err(response) => response,
    }
}

async fn execute(pool: &sqlx::PgPool, mut input: Create<'_>, caller: Caller, headers: &HeaderMap, query: Option<&str>) -> Result<Record, Response> {
    let scope = caller.author();
    let previous = match input.previous_response_id {
        Some(id) => Some(storage::preflight_previous(pool, id, scope).await
            .map_err(|source| storage_error(headers, &source))?
            .ok_or_else(|| not_found(headers, id))?),
        None => None,
    };
    if let Some(previous) = &previous {
        if input.agent_id.is_some_and(|agent| agent != previous.agent_id)
            || input.conversation_id.is_some_and(|thread| thread != previous.conversation_id)
        {
            return Err(not_found(headers, &previous.response_id));
        }
        input.agent_id = Some(&previous.agent_id);
    }
    let conversation = match input.conversation_id {
        Some(thread) => {
            storage::preflight_conversation(pool, thread, scope).await
                .map_err(|source| storage_error(headers, &source))?
                .ok_or_else(|| not_found(headers, thread))?;
            Some(thread)
        }
        None => previous.as_ref().map(|response| response.conversation_id.as_str()),
    };
    let mut history = match previous.as_ref() {
        Some(response) => storage::history(pool, response).await
            .map_err(|source| storage_error(headers, &source))?,
        None => Vec::new(),
    };
    let agent_id = input.agent_id.ok_or_else(|| body_issue(headers, "agent_id", "Agent ID is required"))?;
    let agent = agent::resolve(pool, &input, scope, headers, query).await?;
    storage::check_agent(pool, agent_id, &agent.version, scope)
        .await.map_err(|source| storage_error(headers, &source))?;
    let created_at = chrono::Utc::now().timestamp();
    let execution = input.execution(&history);
    history.clear();
    let result = execute_response_text(&agent.model, &execution, &agent.config, agent.tool_policy, input.text_format.as_ref(), headers).await?;
    let record = Record::new(&input, &agent.model, created_at, &result, conversation)
        .ok_or_else(|| error(StatusCode::BAD_GATEWAY, headers, "Invalid or unsupported text response from model provider"))?;
    if input.store {
        storage::save(pool, &input, &agent.version, scope, previous.as_ref(), &record)
            .await.map_err(|source| storage_error(headers, &source))?;
    }
    Ok(record)
}

fn message_id() -> String {
    format!("msg_{}", Uuid::new_v4())
}

fn text_content(text: &str) -> Value {
    json!({"format":2,"parts":[{"type":"text","text":text}]})
}

fn storage_error(headers: &HeaderMap, source: &storage::Error) -> Response {
    match source {
        storage::Error::Denied => error(StatusCode::FORBIDDEN, headers, source.to_string()),
        storage::Error::AgentChanged => error(StatusCode::CONFLICT, headers, source.to_string()),
        storage::Error::Lineage(mastra_pg::responses_lineage::LineageError::HistoryLimit) =>
            error(StatusCode::BAD_REQUEST, headers, source.to_string()),
        storage::Error::Lineage(mastra_pg::responses_lineage::LineageError::Changed) =>
            error(StatusCode::CONFLICT, headers, source.to_string()),
        _ => internal(headers, source),
    }
}

fn not_found(headers: &HeaderMap, id: &str) -> Response {
    error(StatusCode::NOT_FOUND, headers, format!("Stored response {id} was not found"))
}

fn internal(headers: &HeaderMap, source: &impl std::fmt::Display) -> Response {
    tracing::warn!(%source, "native Responses storage operation failed");
    error(StatusCode::INTERNAL_SERVER_ERROR, headers, "Internal Server Error")
}

fn unsupported(headers: &HeaderMap, field: &str) -> Response {
    error(StatusCode::NOT_IMPLEMENTED, headers, format!("Unsupported native Responses option: {field}"))
}

fn error(status: StatusCode, headers: &HeaderMap, message: impl Into<String>) -> Response {
    native_json(status, json!({"error":message.into()}), headers)
}

fn body_issue(headers: &HeaderMap, field: &str, message: &str) -> Response {
    native_json(StatusCode::BAD_REQUEST, json!({
        "error":"Invalid request body", "issues":[{"field":field,"message":message}]
    }), headers)
}
