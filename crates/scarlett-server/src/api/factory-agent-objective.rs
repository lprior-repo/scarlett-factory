use axum::extract::{Extension, Path, Request};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

use super::agent_reads::{goal_response, query_value};
use super::{
    ProjectReads, factory_scarlett_api_agents, factory_scarlett_api_stored_agents, native_json,
};
use scarlett_runtime::pg::memory_api::MemoryScope;

fn request_scope(request: &Request, headers: &HeaderMap) -> Result<MemoryScope, Response> {
    request
        .extensions()
        .get::<super::parity::ProjectScope>()
        .cloned()
        .map(|scope| MemoryScope::new(scope.org_id(), scope.project_id()))
        .ok_or_else(|| {
            native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                headers,
            )
        })
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Path((agent_id, thread_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    let scope = request
        .extensions()
        .get::<super::parity::ProjectScope>()
        .cloned();
    let headers = request.headers().clone();
    let method = request.method().clone();
    let operation = match method {
        Method::PUT => Operation::Set,
        Method::PATCH => Operation::Update,
        Method::DELETE => Operation::Delete,
        _ => return super::factory_request_gate::not_found(&request),
    };
    if !super::local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            &headers,
        );
    }
    if !factory_scarlett_api_agents::agent_is_registered(&agent_id) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Agent not found"}),
            &headers,
        );
    }
    let scope = match request_scope(&request, &headers) {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let resource_id = query_value(&request, "resourceId");
    let body = if operation == Operation::Delete {
        None
    } else {
        match factory_scarlett_api_stored_agents::read_body(request, &headers).await {
            Ok(body) => Some(body),
            Err(response) => return response,
        }
    };
    if operation != Operation::Delete
        && let Some(response) = validate_agent_goal(operation, body.as_ref(), &headers)
    {
        return response;
    }
    let owner = match read_thread_owner(&storage, &thread_id, scope.as_ref()).await {
        Ok(Some(owner)) => owner,
        Ok(None) => return thread_not_found(&headers),
        Err(error) => return storage_error(error, operation, &headers),
    };
    if resource_id
        .as_deref()
        .is_some_and(|resource| resource != owner)
    {
        return native_json(
            StatusCode::FORBIDDEN,
            json!({"error":"Access denied: thread belongs to a different resource"}),
            &headers,
        );
    }
    match operation {
        Operation::Set => {
            match super::factory_scarlett_api_agent_controller::set_agent_goal(
                &storage.pool,
                &thread_id,
                &owner,
                body.as_ref(),
                scope.as_ref(),
            )
            .await
            {
                Ok(Some(goal)) => native_json(StatusCode::OK, goal_response(Some(goal)), &headers),
                Ok(None) => thread_not_found(&headers),
                Err(error) => storage_error(error, Operation::Set, &headers),
            }
        }
        Operation::Update => match super::factory_scarlett_api_agent_controller::update_agent_goal(
            &storage.pool,
            &thread_id,
            &owner,
            body.as_ref(),
            scope.as_ref(),
        )
        .await
        {
            Ok(goal) => native_json(StatusCode::OK, goal_response(goal), &headers),
            Err(error) => storage_error(error, Operation::Update, &headers),
        },
        Operation::Delete => {
            match super::factory_scarlett_api_agent_controller::delete_goal(
                &storage.pool,
                &thread_id,
                &owner,
                scope.as_ref(),
            )
            .await
            {
                Ok(_) => native_json(StatusCode::OK, json!({}), &headers),
                Err(error) => storage_error(error, Operation::Delete, &headers),
            }
        }
    }
}

async fn read_thread_owner(
    storage: &ProjectReads,
    thread_id: &str,
    scope: Option<&super::parity::ProjectScope>,
) -> Result<Option<String>, sqlx::Error> {
    let Some(scope) = scope else {
        return sqlx::query_scalar::<_, String>(
            r#"SELECT "resourceId" FROM scarlett_threads WHERE id = $1"#,
        )
        .bind(thread_id)
        .fetch_optional(&storage.pool)
        .await;
    };
    let predicate =
        super::factory_scarlett_api_agent_controller::lifecycle::thread_scope_predicate("$2", "$3");
    let sql =
        format!("SELECT t.\"resourceId\" FROM scarlett_threads t WHERE t.id = $1 AND {predicate}");
    sqlx::query_scalar::<_, String>(&sql)
        .bind(thread_id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(&storage.pool)
        .await
}

fn validate_agent_goal(
    operation: Operation,
    body: Option<&Value>,
    headers: &axum::http::HeaderMap,
) -> Option<Response> {
    let Some(body) = body else {
        return (operation == Operation::Set).then(|| {
            native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[{"field":"objective","message":"Invalid input: expected string, received undefined"}]}),
                headers,
            )
        });
    };
    let Value::Object(fields) = body else {
        return Some(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"root","message":"Invalid input: expected object"}]}),
            headers,
        ));
    };
    let mut issues = Vec::new();
    if operation == Operation::Set && !fields.get("objective").is_some_and(Value::is_string) {
        issues.push(json!({"field":"objective","message":"Invalid input: expected string"}));
    }
    for field in ["objective", "judgeModelId"] {
        if fields.get(field).is_some_and(|value| !value.is_string()) {
            issues.push(json!({"field":field,"message":"Invalid input: expected string"}));
        }
    }
    if fields
        .get("maxRuns")
        .is_some_and(|value| !value.is_number())
    {
        issues.push(json!({"field":"maxRuns","message":"Invalid input: expected number"}));
    }
    if fields
        .get("status")
        .is_some_and(|value| !matches!(value.as_str(), Some("active" | "paused" | "done")))
    {
        issues.push(json!({"field":"status","message":"Invalid enum value"}));
    }
    (!issues.is_empty()).then(|| {
        native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            headers,
        )
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Set,
    Update,
    Delete,
}

fn thread_not_found(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Thread not found"}),
        headers,
    )
}

fn storage_error(
    error: impl std::fmt::Display,
    operation: Operation,
    headers: &axum::http::HeaderMap,
) -> Response {
    let message = match operation {
        Operation::Set => "error setting thread goal",
        Operation::Update => "error updating thread goal",
        Operation::Delete => "error clearing thread goal",
    };
    tracing::error!(%error, operation = message, "agent objective mutation failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":message}),
        headers,
    )
}
