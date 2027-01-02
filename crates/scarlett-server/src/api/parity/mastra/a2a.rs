use axum::{
    Json, Router,
    body::{Body, HttpBody as _, to_bytes},
    extract::{Extension, Path, Request},
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header, request::Parts},
    response::{IntoResponse as _, Response},
    routing::post,
};
use scarlett_core::contracts::v8_json_diagnostic::json_parse_error;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::units::{
    ProjectReads,
    parity::{ApiPrincipal, ProjectScope, mastra::stored_scope::StoredScope},
};

#[cfg(test)]
#[path = "a2a/cancel_tests.rs"]
mod cancel_tests;
#[path = "a2a/generation.rs"]
mod generation;
#[path = "a2a/send.rs"]
mod send;
#[path = "a2a/subscription.rs"]
mod subscription;
#[path = "a2a/tasks.rs"]
mod tasks;
#[path = "a2a/wire.rs"]
mod wire;
#[cfg(test)]
const TASK_MIGRATION: &str = include_str!("../../../../../../migrations/0452-a2a-tasks.sql");

use send::message_send;
use subscription::*;
use tasks::*;
use wire::*;

pub(crate) const BODY_LIMIT: usize = 4_718_592;
const STREAM_RESPONSE_LIMIT: usize = 16_777_216;
const PAGE_SIZE_DEFAULT: usize = 50;
const TASK_LOAD: &str = "SELECT task FROM public.scarlett_a2a_tasks WHERE org_id=$1 AND project_id=$2 AND agent_id=$3 AND task_id=$4";
const TASK_LIST_COUNT: &str = "SELECT count(*) FROM public.scarlett_a2a_tasks WHERE org_id=$1 AND project_id=$2 AND agent_id=$3 AND ($4::text IS NULL OR context_id=$4) AND ($5::text IS NULL OR status=$5) AND ($6::bigint IS NULL OR updated_at >= to_timestamp($6::double precision / 1000.0))";
const TASK_LIST: &str = "SELECT task FROM public.scarlett_a2a_tasks WHERE org_id=$1 AND project_id=$2 AND agent_id=$3 AND ($4::text IS NULL OR context_id=$4) AND ($5::text IS NULL OR status=$5) AND ($6::bigint IS NULL OR updated_at >= to_timestamp($6::double precision / 1000.0)) ORDER BY created_at ASC, task_id ASC LIMIT $7 OFFSET $8";
const TASK_CANCEL: &str = r#"UPDATE public.scarlett_a2a_tasks SET task=jsonb_set(task,'{status}',$5,true),status='canceled',updated_at=now()
    WHERE org_id=$1 AND project_id=$2 AND agent_id=$3 AND task_id=$4
      AND status NOT IN ('completed','failed','canceled','rejected') RETURNING task"#;
const TASK_START: &str = r#"INSERT INTO public.scarlett_a2a_tasks
    (org_id,project_id,agent_id,task_id,context_id,status,task)
    VALUES ($1,$2,$3,$4,$5,$6,$7)
    ON CONFLICT (org_id,project_id,agent_id,task_id) DO UPDATE SET
        context_id=EXCLUDED.context_id,status=EXCLUDED.status,task=EXCLUDED.task,updated_at=now()
    WHERE public.scarlett_a2a_tasks.status IN ('submitted','input-required','auth-required')
    RETURNING task"#;
const TASK_COMPLETE: &str = r#"UPDATE public.scarlett_a2a_tasks SET task=$5,status=$6,updated_at=now()
    WHERE org_id=$1 AND project_id=$2 AND agent_id=$3 AND task_id=$4
      AND status NOT IN ('canceled','completed','failed','rejected') RETURNING task"#;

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

pub(crate) fn routes() -> Router {
    Router::new().route("/api/a2a/{agent_id}", post(handle))
}

fn verified_scope(request: &Request) -> Option<(ProjectScope, StoredScope)> {
    let project = request.extensions().get::<ProjectScope>()?;
    let principal = request.extensions().get::<ApiPrincipal>()?;
    let stored = StoredScope::new(project.org_id(), project.project_id(), principal.user_id());
    Some((project.clone(), stored))
}

async fn published(
    storage: &ProjectReads,
    scope: &StoredScope,
    caller: &str,
    id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    if let Some(agent) = crate::units::factory_scarlett_api_agents::rendered_agent("agents", id) {
        return Ok(Some(agent));
    }
    Ok(
        crate::units::factory_scarlett_api_stored_agents::get_resolved_in(
            &storage.pool,
            Some(scope),
            id,
            "published",
        )
        .await?
        .filter(|agent| {
            agent["status"] == "published"
                && crate::units::factory_scarlett_api_agent_generate::stored::visible(
                    agent["authorId"].as_str(),
                    agent["visibility"].as_str(),
                    caller,
                )
        }),
    )
}

async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let Some((project, stored_scope)) = verified_scope(&request) else {
        return json_response(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            &headers,
        );
    };
    if agent_id.is_empty() || agent_id.len() > 256 {
        return json_response(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Agent with id {agent_id} not found")}),
            &headers,
        );
    }
    let caller = request
        .extensions()
        .get::<ApiPrincipal>()
        .map(|principal| principal.user_id())
        .unwrap_or_default();
    let agent = match published(&storage, &stored_scope, caller, &agent_id).await {
        Ok(Some(agent)) => agent,
        Ok(None) => {
            return json_response(
                StatusCode::NOT_FOUND,
                json!({"error":format!("Agent with id {agent_id} not found")}),
                &headers,
            );
        }
        Err(error) => {
            tracing::warn!(%error, "A2A agent lookup failed");
            return json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                &headers,
            );
        }
    };
    execute_request(&storage, request, project, stored_scope, &agent_id, agent).await
}

async fn execute_request(
    storage: &ProjectReads,
    request: Request,
    project: ProjectScope,
    stored_scope: StoredScope,
    agent_id: &str,
    agent: Value,
) -> Response {
    let headers = request.headers().clone();
    if request
        .body()
        .size_hint()
        .upper()
        .is_some_and(|size| size > BODY_LIMIT as u64)
    {
        return json_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
            &headers,
        );
    }
    let (parts, body) = request.into_parts();
    let bytes = match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return json_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error":"Request body too large"}),
                &headers,
            );
        }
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
        || body
            .get("method")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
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
    let Some(method) = normalize_method(raw_method, version) else {
        return rpc_error(
            &headers,
            id,
            RpcError::new(-32601, format!("Method not found: {raw_method}")),
        );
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
        "tasks/get" => get_task(&storage.pool, &project, agent_id, rpc, version, &headers).await,
        "tasks/cancel" => cancel_task(storage, &project, agent_id, rpc, version, &headers).await,
        "tasks/list" => list_tasks(&storage.pool, &project, agent_id, rpc, version, &headers).await,
        "tasks/resubscribe" => {
            resubscribe_task(&storage.pool, &project, agent_id, rpc, version, &headers).await
        }
        "message/send" => {
            message_send(
                storage,
                parts,
                project,
                stored_scope,
                agent_id,
                agent,
                rpc,
                version,
                false,
                &headers,
            )
            .await
        }
        "message/stream" => {
            message_send(
                storage,
                parts,
                project,
                stored_scope,
                agent_id,
                agent,
                rpc,
                version,
                true,
                &headers,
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
    jiff::Timestamp::now().to_string()
}

fn json_response(status: StatusCode, body: Value, headers: &HeaderMap) -> Response {
    let mut response = (status, Json(body)).into_response();
    crate::units::add_cors(headers, response.headers_mut());
    response
}

fn raw_response(status: StatusCode, body: Body, headers: &HeaderMap) -> Response {
    let mut response = (status, body).into_response();
    crate::units::add_cors(headers, response.headers_mut());
    response
}

fn rpc_success(headers: &HeaderMap, id: Value, result: Value) -> Response {
    json_response(
        StatusCode::OK,
        json!({"jsonrpc":"2.0","id":id,"result":result}),
        headers,
    )
}

fn rpc_error(headers: &HeaderMap, id: Value, error: RpcError) -> Response {
    json_response(StatusCode::OK, error.body(id), headers)
}
