use axum::extract::{Extension, Path, Request};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::json;

use super::agent_reads::{goal_response, query_value};
use super::{
    ProjectReads, factory_scarlett_api_agents, factory_scarlett_api_stored_agents, native_json,
};

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Path((agent_id, thread_id)): Path<(String, String)>,
    request: Request,
) -> Response {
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
    let resource_id = query_value(&request, "resourceId");
    let body = if operation == Operation::Delete {
        None
    } else {
        match factory_scarlett_api_stored_agents::read_body(request, &headers).await {
            Ok(body) => Some(body),
            Err(response) => return response,
        }
    };
    let validation_method = match operation {
        Operation::Set => Method::POST,
        Operation::Update => Method::PUT,
        Operation::Delete => Method::DELETE,
    };
    if let Some(response) = super::factory_scarlett_api_agent_controller::validate_goal_body(
        validation_method,
        body.as_ref(),
        &headers,
    ) {
        return response;
    }
    if let Some(response) = validate_objective_fields(operation, body.as_ref(), &headers) {
        return response;
    }
    let owner = match sqlx::query_scalar::<_, String>(
        r#"SELECT "resourceId" FROM scarlett_threads WHERE id = $1"#,
    )
    .bind(&thread_id)
    .fetch_optional(&storage.pool)
    .await
    {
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
            json!({"error":"Access denied: thread resource mismatch"}),
            &headers,
        );
    }
    match operation {
        Operation::Set => {
            match super::factory_scarlett_api_agent_controller::set_goal(
                &storage.pool,
                &thread_id,
                &owner,
                body.as_ref(),
            )
            .await
            {
                Ok(Some(goal)) => native_json(StatusCode::OK, goal_response(Some(goal)), &headers),
                Ok(None) => thread_not_found(&headers),
                Err(error) => storage_error(error, Operation::Set, &headers),
            }
        }
        Operation::Update => {
            match super::factory_scarlett_api_agent_controller::update_goal(
                &storage.pool,
                &thread_id,
                &owner,
                body.as_ref(),
            )
            .await
            {
                Ok(goal) => native_json(StatusCode::OK, goal_response(goal), &headers),
                Err(error) => storage_error(error, Operation::Update, &headers),
            }
        }
        Operation::Delete => {
            match super::factory_scarlett_api_agent_controller::delete_goal(
                &storage.pool,
                &thread_id,
                &owner,
            )
            .await
            {
                Ok(_) => native_json(StatusCode::OK, json!({}), &headers),
                Err(error) => storage_error(error, Operation::Delete, &headers),
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Set,
    Update,
    Delete,
}

fn validate_objective_fields(
    operation: Operation,
    body: Option<&serde_json::Value>,
    headers: &axum::http::HeaderMap,
) -> Option<Response> {
    if operation == Operation::Delete {
        return None;
    }
    let Some(serde_json::Value::Object(fields)) = body else {
        return None;
    };
    let allowed = match operation {
        Operation::Set => &["objective", "judgeModelId", "maxRuns"][..],
        Operation::Update => &["judgeModelId", "maxRuns", "status"][..],
        Operation::Delete => &[][..],
    };
    let unknown = fields.keys().find(|field| !allowed.contains(&field.as_str()));
    unknown.map(|field| {
        native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error":"Invalid request body",
                "issues":[{"field":field,"message":"Unrecognized key"}]
            }),
            headers,
        )
    })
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
