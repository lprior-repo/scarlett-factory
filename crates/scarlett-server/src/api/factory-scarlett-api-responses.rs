use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use uuid::Uuid;

pub(super) use super::factory_scarlett_api_agent_generate::TextFormat;
use super::factory_scarlett_api_agent_generate::execute_response_text;
use super::factory_scarlett_api_auth::{
    BODY_LIMIT, parse_json_body, payload_too_large, received_type, root_object_error,
};
use super::factory_scarlett_api_stored_agents::{hono_param, models::Selections};
use super::parity::mastra::stored_scope::StoredScope;
use super::{ProjectReads, native_json};

pub(super) use super::factory_scarlett_api_agent_generate::{
    empty_container, plain_memory, valid_model_id,
};

#[path = "factory-scarlett-api-responses/agent.rs"]
mod agent;
#[path = "factory-scarlett-api-responses/compose.rs"]
pub(super) mod compose;
#[path = "factory-scarlett-api-responses/events.rs"]
mod events;
#[path = "factory-scarlett-api-responses/record.rs"]
mod record;
#[path = "factory-scarlett-api-responses/request.rs"]
mod request;
#[path = "factory-scarlett-api-responses/schema.rs"]
mod schema;
#[path = "factory-scarlett-api-responses/storage.rs"]
mod storage;

use record::Record;
use request::Create;

const PREFIX: &str = "/api/v1/responses";
const ITEM_PREFIX: &str = "/api/v1/responses/";

pub(super) async fn dispatch(request: Request, path: &str) -> Response {
    let project_id = match super::factory_scarlett_api_conversations::resolve_project(
        request.headers(),
        request.extensions(),
    ) {
        Ok(project_id) => project_id,
        Err(response) => return response,
    };
    if path == PREFIX && request.method() == Method::POST {
        return create(request, project_id).await;
    }
    let headers = request.headers();
    let Some(id) = path
        .strip_prefix(ITEM_PREFIX)
        .filter(|id| !id.is_empty() && !id.contains('/'))
    else {
        return error(StatusCode::NOT_FOUND, headers, "Not found");
    };
    let id = hono_param(id);
    if !matches!(*request.method(), Method::GET | Method::DELETE) {
        return not_found(headers, &id);
    }
    let Some(storage) = request.extensions().get::<ProjectReads>() else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            headers,
            "Internal Server Error",
        );
    };
    let caller = compose::scope(request.extensions());
    let result = if request.method() == Method::GET {
        storage::get(&storage.pool, &id, caller, project_id).await
    } else {
        storage::delete(&storage.pool, &id, caller, project_id).await
    };
    match result {
        Ok(Some(body)) => native_json(StatusCode::OK, body, headers),
        Ok(None) => not_found(headers, &id),
        Err(source) => storage_error(headers, &source),
    }
}

async fn create(request: Request, project_id: Uuid) -> Response {
    let (parts, body) = request.into_parts();
    let project_scope = parts.extensions.get::<super::parity::ProjectScope>().cloned();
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
    let Some(storage) = parts.extensions.get::<ProjectReads>() else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            headers,
            "Internal Server Error",
        );
    };
    let Some(stored_scope) = StoredScope::from_verified(&parts.extensions) else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            headers,
            "Internal Server Error",
        );
    };
    let caller = compose::scope(&parts.extensions);
    let selections = parts
        .extensions
        .get::<std::sync::Arc<Selections>>()
        .map(AsRef::as_ref);
    let stream = input.stream;
    let result = execute(
        storage,
        &stored_scope,
        selections,
        input,
        caller,
        project_id,
        headers,
        parts.uri.query(),
        project_scope.as_ref(),
    )
    .await;
    match result {
        Ok(record) if stream => events::reply(record.public(), headers),
        Ok(record) => native_json(StatusCode::OK, record.public(), headers),
        Err(response) => response,
    }
}

async fn execute(
    project: &ProjectReads,
    stored_scope: &StoredScope,
    selections: Option<&Selections>,
    mut input: Create<'_>,
    caller: &str,
    project_id: Uuid,
    headers: &HeaderMap,
    query: Option<&str>,
    project_scope: Option<&super::parity::ProjectScope>,
) -> Result<Record, Response> {
    let pool = &project.pool;
    let (ancestors, history) = if let Some(id) = input.previous_response_id {
        storage::history(pool, id, caller, project_id, &input)
            .await
            .map_err(|source| storage_error(headers, &source))?
            .ok_or_else(|| not_found(headers, id))?
    } else {
        (Vec::new(), Vec::new())
    };
    let parent = ancestors.first();
    let agent_id = parent
        .map(|row| row.agent_id.as_str())
        .or(input.agent_id)
        .ok_or_else(|| body_issue(headers, "root", "agent_id is required"))?;
    let agent = agent::resolve(
        pool, stored_scope, selections, agent_id, &input, caller, headers, query,
    )
    .await?;
    storage::check_agent(pool, agent_id, &agent.version, caller)
        .await
        .map_err(|source| storage_error(headers, &source))?;
    if input.previous_response_id.is_some() && !plain_memory(&agent.config["memory"]) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            headers,
            "previous_response_id requires the target agent to have memory storage configured",
        ));
    }
    if input.store && !plain_memory(&agent.config["memory"]) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            headers,
            "Stored responses require the target agent to have memory storage configured",
        ));
    }
    if input.conversation_id.is_some() && !plain_memory(&agent.config["memory"]) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            headers,
            "conversation_id requires the target agent to have memory storage configured",
        ));
    }
    if let Some(conversation_id) = input.conversation_id {
        match storage::conversation(pool, conversation_id, caller, project_id).await {
            Ok(Some(_)) => {}
            Ok(None) | Err(storage::Error::NotFound) => {
                return Err(not_found(headers, conversation_id));
            }
            Err(source) => return Err(storage_error(headers, &source)),
        }
    }
    let created_at = jiff::Timestamp::now().as_second();
    let execution = input.execution(history);
    let funding = agent.model.split_once('/').and_then(|(provider, model_id)| {
        super::factory_scarlett_api_agent_generate::call_funding::for_provider(
            &project.pool,
            scope,
            provider,
            model_id,
            agent_id,
            &format!("response:{}", Uuid::new_v4()),
        )
    });
    let result = execute_response_text(
        project,
        caller,
        &agent.model,
        &execution,
        &agent.config,
        agent.tool_policy,
        input.text_format.as_ref(),
        headers,
        funding,
    )
    .await?;
    let record = Record::new(
        &input,
        agent_id,
        &agent.model,
        &agent.version,
        created_at,
        &result,
        parent,
    )
    .ok_or_else(|| invalid_answer(headers))?;
    if input.store {
        storage::save(
            pool,
            &input,
            agent_id,
            &agent.version,
            caller,
            project_id,
            &ancestors,
            &record,
        )
        .await
        .map_err(|source| storage_error(headers, &source))?;
    }
    Ok(record)
}

/// Text messages in the shape the agents accept, or `None` for anything else.
pub(super) fn input_messages(input: &Value) -> Option<Vec<Value>> {
    request::messages(Some(input))
}

/// The model a registered agent answers with when the caller asks for `requested`.
pub(super) async fn turn_model(
    pool: &sqlx::PgPool,
    selections: Option<&Selections>,
    scope: Option<&super::parity::mastra::stored_scope::StoredScope>,
    agent_id: &str,
    requested: Option<&str>,
    headers: &HeaderMap,
) -> Result<String, Response> {
    agent::registered(pool, selections, scope, agent_id, requested, headers)
        .await
        .map(|agent| agent.model)
}

/// One text answer from a registered agent, without storing a conversation.
pub(super) async fn text_turn(
    project: &ProjectReads,
    agent_id: &str,
    model: &str,
    body: Value,
    headers: &HeaderMap,
    scope: Option<&super::parity::ProjectScope>,
) -> Result<Value, Response> {
    let agent =
        agent::registered(&project.pool, None, None, agent_id, Some(model), headers).await?;
    let funding = agent.model.split_once('/').and_then(|(provider, model_id)| {
        super::factory_scarlett_api_agent_generate::call_funding::for_provider(
            &project.pool,
            scope,
            provider,
            model_id,
            agent_id,
            &format!("text-turn:{}", Uuid::new_v4()),
        )
    });
    let result = execute_response_text(
        project,
        compose::LOCAL_SCOPE,
        &agent.model,
        &body,
        &agent.config,
        agent.tool_policy,
        None,
        headers,
        funding,
    )
    .await?;
    record::answer(&result, &agent.model).ok_or_else(|| invalid_answer(headers))
}

fn invalid_answer(headers: &HeaderMap) -> Response {
    error(
        StatusCode::BAD_GATEWAY,
        headers,
        "Invalid or unsupported text response from model provider",
    )
}

fn message_id() -> String {
    format!("msg_{}", Uuid::new_v4())
}

fn text_content(text: &str) -> Value {
    json!({"format":2,"parts":[{"type":"text","text":text}]})
}

fn storage_error(headers: &HeaderMap, source: &storage::Error) -> Response {
    match source {
        // Create/save ownership failures stay 403 (contract section 0 ownership check and
        // "Resolved open items: Create on foreign resource"). Only lookups hide a foreign
        // row, and they do so by returning Ok(None), never through this error.
        storage::Error::Denied => error(StatusCode::FORBIDDEN, headers, source.to_string()),
        storage::Error::NotFound => branch_not_found(headers),
        storage::Error::Mismatch(field) => {
            body_issue(headers, field, "Does not match the previous response")
        }
        storage::Error::AgentChanged
        | storage::Error::Referenced
        | storage::Error::Lineage(scarlett_runtime::pg::responses_lineage::LineageError::Changed) => {
            error(StatusCode::CONFLICT, headers, source.to_string())
        }
        storage::Error::Lineage(
            scarlett_runtime::pg::responses_lineage::LineageError::HistoryLimit,
        ) => error(StatusCode::PAYLOAD_TOO_LARGE, headers, source.to_string()),
        storage::Error::Sql(sql)
        | storage::Error::Lineage(
            scarlett_runtime::pg::responses_lineage::LineageError::Database(sql),
        ) if sql
            .as_database_error()
            .and_then(|error| error.code())
            .as_deref()
            == Some("55P03") =>
        {
            error(
                StatusCode::CONFLICT,
                headers,
                "The stored Responses lineage is busy",
            )
        }
        _ => internal(headers, source),
    }
}

fn not_found(headers: &HeaderMap, _id: &str) -> Response {
    branch_not_found(headers)
}

fn branch_not_found(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":{"code":"BRANCH_NOT_FOUND","message":"Thread branch was not found or is not accessible."}}),
        headers,
    )
}

fn internal(headers: &HeaderMap, source: &impl std::fmt::Display) -> Response {
    tracing::warn!(%source, "native Responses storage operation failed");
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        headers,
        "Internal Server Error",
    )
}

fn unsupported(headers: &HeaderMap, field: &str) -> Response {
    error(
        StatusCode::NOT_IMPLEMENTED,
        headers,
        format!("Unsupported native Responses option: {field}"),
    )
}

fn error(status: StatusCode, headers: &HeaderMap, message: impl Into<String>) -> Response {
    native_json(status, json!({"error":message.into()}), headers)
}

fn body_issue(headers: &HeaderMap, field: &str, message: &str) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({
            "error":"Invalid request body", "issues":[{"field":field,"message":message}]
        }),
        headers,
    )
}
