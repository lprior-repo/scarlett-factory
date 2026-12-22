use axum::body::{HttpBody, to_bytes};
use axum::extract::{Extension, Path, Request};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header, request::Parts};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgPool;

use uuid::Uuid;

use scarlett_core::contracts::v8_json_diagnostic::json_parse_error;

use super::factory_request_auth::resolve_request_auth;
use super::{ProjectReads, factory_health, native_json, native_raw_json};

const BODY_LIMIT: usize = 4_718_592;
const STREAM_RESPONSE_LIMIT: usize = 16_777_216;
const TASK_TYPE_PREFIX: &str = "a2a-task:";
const PAGE_SIZE_DEFAULT: usize = 50;
const TASK_LOAD: &str =
    "SELECT value FROM scarlett_thread_state WHERE \"threadId\" = $1 AND type = $2";
const TASK_LIST_COUNT: &str = "SELECT count(*) FROM scarlett_thread_state WHERE \"threadId\" = $1 AND left(type, length($2)) = $2 AND ($3::text IS NULL OR value->>'contextId' = $3) AND ($4::text IS NULL OR value #>> '{status,state}' = $4) AND ($5::bigint IS NULL OR ((value #>> '{status,timestamp}')::timestamptz >= to_timestamp($5::double precision / 1000.0)))";
const TASK_LIST: &str = "SELECT value FROM scarlett_thread_state WHERE \"threadId\" = $1 AND left(type, length($2)) = $2 AND ($3::text IS NULL OR value->>'contextId' = $3) AND ($4::text IS NULL OR value #>> '{status,state}' = $4) AND ($5::bigint IS NULL OR ((value #>> '{status,timestamp}')::timestamptz >= to_timestamp($5::double precision / 1000.0))) ORDER BY \"createdAt\" ASC, type ASC LIMIT $6 OFFSET $7";

const TASK_CANCEL: &str = r#"UPDATE scarlett_thread_state SET value = jsonb_set(value, '{status}', $3, true),
    "updatedAt" = now() AT TIME ZONE 'UTC', "updatedAtZ" = now()
    WHERE "threadId" = $1 AND type = $2
      AND COALESCE(value #>> '{status,state}', '') NOT IN ('completed', 'failed', 'canceled', 'rejected')
    RETURNING value"#;
const TASK_START: &str = r#"INSERT INTO scarlett_thread_state ("threadId", type, value, "createdAt", "createdAtZ", "updatedAt", "updatedAtZ")
    VALUES ($1, $2, $3, now() AT TIME ZONE 'UTC', now(), now() AT TIME ZONE 'UTC', now())
    ON CONFLICT ("threadId", type) DO UPDATE SET value = EXCLUDED.value,
        "updatedAt" = EXCLUDED."updatedAt", "updatedAtZ" = EXCLUDED."updatedAtZ"
    WHERE scarlett_thread_state.value #>> '{status,state}' IN ('submitted', 'input-required', 'auth-required')
    RETURNING value"#;
const TASK_COMPLETE: &str = r#"UPDATE scarlett_thread_state SET value = $3,
    "updatedAt" = now() AT TIME ZONE 'UTC', "updatedAtZ" = now()
    WHERE "threadId" = $1 AND type = $2 AND COALESCE(value #>> '{status,state}', '') NOT IN ('canceled', 'completed', 'failed', 'rejected')
    RETURNING value"#;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Version {
    V03,
    V10,
}

#[derive(Clone)]
struct RpcRequest {
    id: Value,
    method: String,
    params: Value,
}

struct RpcError {
    code: i32,
    message: String,
    data: Option<Value>,
}

impl RpcError {
    fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }

    fn body(&self, id: Value) -> Value {
        let mut error = json!({"code":self.code,"message":self.message});
        if let Some(data) = &self.data {
            error["data"] = data.clone();
        }
        json!({"jsonrpc":"2.0","id":id,"error":error})
    }
}

#[path = "factory-scarlett-api-a2a/generation.rs"]
mod generation;
#[path = "factory-scarlett-api-a2a/send.rs"]
mod send;
#[path = "factory-scarlett-api-a2a/subscription.rs"]
mod subscription;
#[path = "factory-scarlett-api-a2a/tasks.rs"]
mod tasks;
#[path = "factory-scarlett-api-a2a/wire.rs"]
mod wire;
use send::message_send;
use subscription::*;
use tasks::*;
use wire::*;

pub(super) async fn published(
    storage: &ProjectReads,
    id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    if let Some(agent) = super::factory_scarlett_api_agents::rendered_agent("agents", id) {
        return Ok(Some(agent));
    }
    Ok(
        super::factory_scarlett_api_stored_agents::get_resolved(&storage.pool, id, "published")
            .await?
            .filter(|agent| {
                agent["status"] == "published"
                    && super::factory_scarlett_api_agent_generate::visible(
                        agent["authorId"].as_str(),
                        agent["visibility"].as_str(),
                        super::factory_request_auth::LOCAL_USER_ID,
                    )
            }),
    )
}
pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    if request.method() == axum::http::Method::OPTIONS {
        return factory_health::options(request.headers());
    }
    if request.method() != axum::http::Method::POST {
        return super::factory_scarlett_api_builder::plain_not_found(request.headers());
    }
    if resolve_request_auth(&request).is_err() {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }

    let agent = match published(&storage, &agent_id).await {
        Ok(Some(agent)) => agent,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("Agent with id {agent_id} not found")}),
                request.headers(),
            );
        }
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                request.headers(),
            );
        }
    };
    execute_request(&storage, request, &agent_id, agent).await
}
async fn execute_request(
    storage: &ProjectReads,
    request: Request,
    agent_id: &str,
    agent: Value,
) -> Response {
    let headers = request.headers().clone();
    let invalid_size = || {
        native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
            &headers,
        )
    };
    if request
        .body()
        .size_hint()
        .upper()
        .is_some_and(|size| size > BODY_LIMIT as u64)
    {
        return invalid_size();
    }
    let (parts, body) = request.into_parts();
    let bytes = match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => return invalid_size(),
    };
    let body = match serde_json::from_slice::<Value>(&bytes) {
        Ok(body) => body,
        Err(error) => {
            let text = String::from_utf8_lossy(&bytes);
            let message = json_parse_error(&text).unwrap_or_else(|| error.to_string());
            return rpc_error(&headers, Value::Null, RpcError::new(-32700, message));
        }
    };
    let Some(id) = body
        .get("id")
        .filter(|id| {
            id.is_null()
                || id.is_string()
                || (id.is_number() && !id.as_f64().is_some_and(|number| !number.is_finite()))
        })
        .cloned()
    else {
        return rpc_error(
            &headers,
            Value::Null,
            RpcError::new(-32600, "Invalid Request"),
        );
    };
    if !body.is_object()
        || body["jsonrpc"] != "2.0"
        || body.get("method").and_then(Value::as_str).is_none()
    {
        return rpc_error(
            &headers,
            Value::Null,
            RpcError::new(-32600, "Invalid Request"),
        );
    }
    if body
        .get("method")
        .and_then(Value::as_str)
        .is_some_and(str::is_empty)
    {
        return rpc_error(
            &headers,
            Value::Null,
            RpcError::new(-32600, "Invalid Request"),
        );
    }
    let raw_version = headers
        .get("A2A-Version")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("0.3");
    let version = match raw_version {
        "0.3" => Version::V03,
        "1.0" => Version::V10,
        version => {
            return rpc_error(
                &headers,
                id,
                RpcError::new(-32009, format!("Version not supported: {version}"))
                    .with_data(json!({"version":version})),
            );
        }
    };
    let raw_method = body["method"].as_str().unwrap_or_default();
    let method = match normalize_method(raw_method, version) {
        Some(method) => method,
        None => {
            return rpc_error(
                &headers,
                id,
                RpcError::new(-32601, format!("Method not found: {raw_method}")),
            );
        }
    };
    let mut body = body;
    let params = body
        .get_mut("params")
        .map(Value::take)
        .unwrap_or_else(|| json!({}));
    if !params.is_object() {
        return rpc_error(&headers, id, RpcError::new(-32602, "Invalid params"));
    }
    let rpc = RpcRequest {
        id,
        method: method.to_owned(),
        params,
    };
    match rpc.method.as_str() {
        "tasks/get" => get_task(&storage.pool, agent_id, rpc, version, &headers).await,
        "tasks/cancel" => cancel_task(storage, agent_id, rpc, version, &headers).await,
        "tasks/list" => list_tasks(&storage.pool, agent_id, rpc, version, &headers).await,
        "tasks/resubscribe" => {
            resubscribe_task(&storage.pool, agent_id, rpc, version, &headers).await
        }
        "message/send" => {
            message_send(
                storage, parts, agent_id, agent, rpc, version, false, &headers,
            )
            .await
        }
        "message/stream" => {
            message_send(
                storage, parts, agent_id, agent, rpc, version, true, &headers,
            )
            .await
        }
        _ => rpc_error(
            &headers,
            rpc.id,
            RpcError::new(-32601, format!("Method not found: {}", rpc.method)),
        ),
    }
}

fn normalize_method(method: &str, version: Version) -> Option<&'static str> {
    match (version, method) {
        (Version::V03, "message/send") => Some("message/send"),
        (Version::V03, "message/stream") => Some("message/stream"),
        (Version::V03, "tasks/get") => Some("tasks/get"),
        (Version::V03, "tasks/cancel") => Some("tasks/cancel"),
        (Version::V03, "tasks/resubscribe") => Some("tasks/resubscribe"),
        (Version::V10, "SendMessage") => Some("message/send"),
        (Version::V10, "SendStreamingMessage") => Some("message/stream"),
        (Version::V10, "GetTask") => Some("tasks/get"),
        (Version::V10, "ListTasks") => Some("tasks/list"),
        (Version::V10, "SubscribeToTask") => Some("tasks/resubscribe"),
        (Version::V10, "CancelTask") => Some("tasks/cancel"),
        _ => None,
    }
}

fn timestamp() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn rpc_success(headers: &HeaderMap, id: Value, result: Value) -> Response {
    super::factory_scarlett_api_mcp::a2a_response(
        StatusCode::OK,
        json!({"jsonrpc":"2.0","id":id,"result":result}),
        headers,
    )
}

fn rpc_error(headers: &HeaderMap, id: Value, error: RpcError) -> Response {
    super::factory_scarlett_api_mcp::a2a_response(StatusCode::OK, error.body(id), headers)
}
