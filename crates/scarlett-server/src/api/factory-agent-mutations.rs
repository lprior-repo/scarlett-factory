use axum::extract::{Extension, Path, Request};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

use super::{
    ProjectReads, factory_scarlett_api_agent_generate::approval,
    factory_scarlett_api_agent_subscribe as runs, factory_scarlett_api_agents,
    factory_scarlett_api_stored_agents, native_json,
};
use scarlett_runtime::pg::memory_api::MemoryScope;
use scarlett_runtime::pg::workflow_history_import::NATIVE_AGENT_STREAM;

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

pub(super) async fn abort_run(
    Extension(storage): Extension<ProjectReads>,
    Path((agent_id, run_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    if let Some(response) = authorize(&agent_id, &run_id, &request, &headers) {
        return response;
    }
    let scope = match request_scope(&request, &headers) {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let owner = match super::factory_request_auth::resolve_request_auth(&request) {
        Ok(auth) => auth.user_id,
        Err(_) => return unauthorized(&headers),
    };
    let resource = super::agent_reads::query_value(&request, "resourceId");
    let instance = runs::storage_instance_id(&storage);
    let record = match run_record(&storage, &scope, &agent_id, &run_id, &owner).await {
        Ok(record) => record,
        Err(_) => return abort_error(&headers),
    };
    if resource.as_deref().is_some_and(|resource| {
        record.as_ref().is_some_and(|record| {
            record.get("resourceId").and_then(Value::as_str) != Some(resource)
        })
    }) {
        return forbidden(&headers);
    }
    let aborted = match runs::abort_run_scoped(
        instance,
        (scope.org_id(), scope.project_id()),
        &agent_id,
        &run_id,
    )
    .await
    {
        Ok(aborted) => aborted,
        Err(_) => return abort_error(&headers),
    };
    if aborted.is_some()
        && let Err(error) = approval::abort_approval(
            &storage.pool,
            &owner,
            &agent_id,
            Some(&run_id),
            None,
            resource.as_deref(),
            &scope,
        )
        .await
    {
        tracing::warn!(%error, "Could not abort pending approval snapshot");
        return abort_error(&headers);
    }
    if aborted.is_none() {
        return match record {
            Some(record) if finished(&record) => native_json(
                StatusCode::OK,
                json!({"aborted":false,"reason":"finished"}),
                &headers,
            ),
            Some(_) => native_json(StatusCode::OK, json!({"aborted":false}), &headers),
            None => native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Run not found"}),
                &headers,
            ),
        };
    }
    match aborted {
        Some(true) => native_json(StatusCode::OK, json!({"aborted":true}), &headers),
        Some(false) => match run_record(&storage, &scope, &agent_id, &run_id, &owner).await {
            Ok(Some(record)) if finished(&record) => native_json(
                StatusCode::OK,
                json!({"aborted":false,"reason":"finished"}),
                &headers,
            ),
            _ => native_json(StatusCode::OK, json!({"aborted":false}), &headers),
        },
        None => native_json(StatusCode::OK, json!({"aborted":false}), &headers),
    }
}

pub(super) async fn abort_thread(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    if !super::local_mutation_request(&request) {
        return unauthorized(&headers);
    }
    if !factory_scarlett_api_agents::agent_is_registered(&agent_id) {
        return agent_not_found(&headers);
    }
    let auth_owner = match super::factory_request_auth::resolve_request_auth(&request) {
        Ok(auth) => auth.user_id,
        Err(_) => return unauthorized(&headers),
    };
    let scope = match request_scope(&request, &headers) {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let body = match factory_scarlett_api_stored_agents::read_body(request, &headers).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(fields) = body.as_object() else {
        return invalid(&headers, "root");
    };
    let Some(thread_id) = fields
        .get("threadId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return invalid(&headers, "threadId");
    };
    let resource_id = match optional_string(fields, "resourceId", &headers) {
        Ok(resource) => resource,
        Err(response) => return response,
    };
    let expected_run_id = match optional_string(fields, "expectedRunId", &headers) {
        Ok(run_id) => run_id,
        Err(response) => return response,
    };
    let clear_pending = match fields.get("clearPendingSignals") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return invalid(&headers, "clearPendingSignals"),
    };
    let owner = match thread_owner(&storage, &scope, thread_id).await {
        Ok(Some(owner)) => owner,
        Ok(None) => return not_found(&headers),
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"error aborting agent thread"}),
                &headers,
            );
        }
    };
    if resource_id
        .as_deref()
        .is_some_and(|resource| resource != owner)
    {
        return not_found(&headers);
    }
    let resource = resource_id.as_deref().or(Some(&owner));
    let aborted = runs::abort_thread_scoped(
        runs::storage_instance_id(&storage),
        (scope.org_id(), scope.project_id()),
        &agent_id,
        resource,
        thread_id,
        expected_run_id.as_deref(),
        clear_pending,
    )
    .await;
    if matches!(aborted, Ok(true))
        && let Err(error) = approval::abort_approval(
            &storage.pool,
            &auth_owner,
            &agent_id,
            expected_run_id.as_deref(),
            Some(thread_id),
            resource,
            &scope,
        )
        .await
    {
        tracing::warn!(%error, "Could not abort pending approval snapshot");
        return abort_error(&headers);
    }
    let stale = matches!(
        &aborted,
        Err(runs::ThreadRunError::TargetRunMismatch { .. })
    );
    let aborted = match aborted {
        Ok(aborted) => aborted,
        Err(runs::ThreadRunError::TargetRunMismatch { .. }) => false,
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"error aborting agent thread"}),
                &headers,
            );
        }
    };
    if clear_pending && !stale {
        if let Err(error) = delete_persisted(&storage, &scope, thread_id, resource, &[]).await {
            tracing::warn!(%error, "Could not clear persisted agent signals");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"error aborting agent thread"}),
                &headers,
            );
        }
    }
    if !aborted
        && let Some(expected) = expected_run_id.as_deref()
        && let Ok(Some(record)) =
            run_record(&storage, &scope, &agent_id, expected, &auth_owner).await
        && finished(&record)
        && record.get("threadId").and_then(Value::as_str) == Some(thread_id)
        && record
            .get("resourceId")
            .and_then(Value::as_str)
            .is_none_or(|owner| Some(owner) == resource)
    {
        return native_json(
            StatusCode::OK,
            json!({"aborted":false,"reason":"finished"}),
            &headers,
        );
    }
    native_json(StatusCode::OK, json!({"aborted":aborted}), &headers)
}

pub(super) async fn cancel_signals(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    if !super::local_mutation_request(&request) {
        return unauthorized(&headers);
    }
    if !factory_scarlett_api_agents::agent_is_registered(&agent_id) {
        return agent_not_found(&headers);
    }
    let scope = match request_scope(&request, &headers) {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let body = match factory_scarlett_api_stored_agents::read_body(request, &headers).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(fields) = body.as_object() else {
        return invalid(&headers, "root");
    };
    let Some(thread_id) = fields
        .get("threadId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return invalid(&headers, "threadId");
    };
    let resource_id = match optional_string(fields, "resourceId", &headers) {
        Ok(resource) => resource,
        Err(response) => return response,
    };
    let Some(ids) = fields.get("signalIds").and_then(Value::as_array) else {
        return invalid(&headers, "signalIds");
    };
    if ids.is_empty()
        || ids.len() > 1000
        || ids.iter().any(|id| id.as_str().is_none_or(str::is_empty))
    {
        return invalid(&headers, "signalIds");
    }
    let ids = ids
        .iter()
        .map(|id| id.as_str().unwrap_or_default().to_owned())
        .collect::<Vec<_>>();
    let owner = match thread_owner(&storage, &scope, thread_id).await {
        Ok(Some(owner)) => owner,
        Ok(None) => return not_found(&headers),
        Err(_) => return cancel_error(&headers),
    };
    if resource_id
        .as_deref()
        .is_some_and(|resource| resource != owner)
    {
        return not_found(&headers);
    }
    let resource = resource_id.as_deref().or(Some(&owner));
    let mut cancelled = runs::cancel_queued_scoped(
        runs::storage_instance_id(&storage),
        (scope.org_id(), scope.project_id()),
        &agent_id,
        resource,
        thread_id,
        &ids,
    );
    match delete_persisted(&storage, &scope, thread_id, resource, &ids).await {
        Ok(mut stored) => cancelled.append(&mut stored),
        Err(error) => {
            tracing::warn!(%error, "Could not cancel persisted agent signals");
            return cancel_error(&headers);
        }
    }
    let mut ordered = Vec::new();
    for id in ids {
        if cancelled.iter().any(|cancelled| cancelled == &id) && !ordered.contains(&id) {
            ordered.push(id);
        }
    }
    native_json(
        StatusCode::OK,
        json!({"cancelledSignalIds":ordered}),
        &headers,
    )
}

fn authorize(
    agent_id: &str,
    run_id: &str,
    request: &Request,
    headers: &HeaderMap,
) -> Option<Response> {
    if run_id.is_empty() {
        return Some(invalid(headers, "runId"));
    }
    if !super::local_mutation_request(request) {
        return Some(unauthorized(headers));
    }
    (!factory_scarlett_api_agents::agent_is_registered(agent_id)).then(|| agent_not_found(headers))
}

async fn run_record(
    storage: &ProjectReads,
    scope: &MemoryScope,
    agent_id: &str,
    run_id: &str,
    auth: &str,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar::<_, Value>(
        r#"SELECT snapshot FROM public.scarlett_workflow_snapshot
        WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'agentId'=$3 AND snapshot->>'owner'=$4
        AND (
            EXISTS (
                SELECT 1 FROM public.scarlett_threads thread
                WHERE thread.id=snapshot->>'threadId' AND thread.org_id=$5 AND thread.project_id=$6
            )
            OR (
                snapshot->>'threadId' IS NULL
                AND snapshot->>'orgId'=$5
                AND snapshot->>'projectId'=$6::text
            )
        )"#,
    )
    .bind(NATIVE_AGENT_STREAM)
    .bind(run_id)
    .bind(agent_id)
    .bind(auth)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .fetch_optional(&storage.pool)
    .await
}

fn finished(record: &Value) -> bool {
    matches!(
        record.get("status").and_then(Value::as_str),
        Some("success" | "failed" | "aborted" | "interrupted")
    )
}

async fn thread_owner(
    storage: &ProjectReads,
    scope: &MemoryScope,
    thread_id: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>(
        r#"SELECT "resourceId" FROM scarlett_threads WHERE id=$1 AND org_id=$2 AND project_id=$3"#,
    )
    .bind(thread_id)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .fetch_optional(&storage.pool)
    .await
}

async fn delete_persisted(
    storage: &ProjectReads,
    scope: &MemoryScope,
    thread_id: &str,
    resource: Option<&str>,
    ids: &[String],
) -> Result<Vec<String>, sqlx::Error> {
    let mut sql = String::from(
        r#"DELETE FROM public.scarlett_messages WHERE thread_id=$1
        AND "resourceId" IS NOT DISTINCT FROM $2 AND role='signal'
        AND org_id=$3 AND project_id=$4
        AND content::jsonb #>> '{metadata,signal,status}'='pending'"#,
    );
    if !ids.is_empty() {
        sql.push_str(" AND content::jsonb #>> '{metadata,signal,id}'=ANY($5)");
    }
    sql.push_str(" RETURNING content::jsonb #>> '{metadata,signal,id}'");
    let mut query = sqlx::query_scalar::<_, Option<String>>(&sql)
        .bind(thread_id)
        .bind(resource)
        .bind(scope.org_id())
        .bind(scope.project_id());
    if !ids.is_empty() {
        query = query.bind(ids);
    }
    Ok(query
        .fetch_all(&storage.pool)
        .await?
        .into_iter()
        .flatten()
        .collect())
}

fn optional_string(
    fields: &serde_json::Map<String, Value>,
    key: &str,
    headers: &HeaderMap,
) -> Result<Option<String>, Response> {
    match fields.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(invalid(headers, key)),
    }
}

fn invalid(headers: &HeaderMap, field: &str) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":field,"message":"Invalid input"}]}),
        headers,
    )
}

fn unauthorized(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::UNAUTHORIZED,
        json!({"error":"unauthorized"}),
        headers,
    )
}

fn agent_not_found(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Agent not found"}),
        headers,
    )
}

fn forbidden(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::FORBIDDEN,
        json!({"error":"Access denied: thread belongs to a different resource"}),
        headers,
    )
}

fn abort_error(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error aborting agent run"}),
        headers,
    )
}

fn cancel_error(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error cancelling pending thread signals"}),
        headers,
    )
}
