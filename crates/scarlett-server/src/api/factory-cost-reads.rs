mod cursor;
mod query;
mod store;

use axum::{
    Extension,
    extract::{Path, Request},
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ProjectReads, native_json, parity};
use query::Query;

fn timestamp(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

fn millis(value: Option<i64>) -> Result<Value, ()> {
    value
        .map(|value| {
            DateTime::from_timestamp_millis(value)
                .map(|value| Value::String(timestamp(value)))
                .ok_or(())
        })
        .transpose()
        .map(|value| value.unwrap_or(Value::Null))
}

fn money(known: Option<i64>, complete: bool) -> Value {
    if complete {
        json!({"microUsd": known.unwrap_or(0).to_string()})
    } else {
        Value::Null
    }
}

fn error(headers: &HeaderMap, status: StatusCode, code: &str, message: &str) -> Response {
    native_json(status, json!({"error": code, "message": message}), headers)
}

fn auth_error(headers: &HeaderMap, error: parity::ApiError) -> Response {
    let status = error.status();
    let (status, code, message) = match status {
        StatusCode::UNAUTHORIZED => (status, "unauthorized", "Authentication required."),
        StatusCode::FORBIDDEN => (status, "forbidden", "Access denied."),
        StatusCode::NOT_FOUND => (status, "project_not_found", "Project not found."),
        StatusCode::BAD_REQUEST => (status, "invalid_query", "Invalid project selection."),
        _ => (
            StatusCode::SERVICE_UNAVAILABLE,
            "cost_data_unavailable",
            "Cost data is temporarily unavailable.",
        ),
    };
    error(headers, status, code, message)
}

fn database_error(headers: &HeaderMap, cause: &sqlx::Error) -> Response {
    if store::timed_out(cause) {
        error(
            headers,
            StatusCode::GATEWAY_TIMEOUT,
            "cost_query_timeout",
            "The cost query timed out; retry with a narrower window.",
        )
    } else {
        tracing::warn!(reason = ?cause, "cost read failed");
        error(
            headers,
            StatusCode::SERVICE_UNAVAILABLE,
            "cost_data_unavailable",
            "Cost data is temporarily unavailable.",
        )
    }
}

fn invalid(headers: &HeaderMap) -> Response {
    error(
        headers,
        StatusCode::BAD_REQUEST,
        "invalid_query",
        "Invalid cost query, filter, limit, or cursor.",
    )
}

async fn scope(
    storage: &ProjectReads,
    request: &Request,
    id: &str,
) -> Result<(String, Uuid), Response> {
    let headers = request.headers();
    let (_, scope) = parity::authorize_request(&storage.pool, request)
        .await
        .map_err(|cause| auth_error(headers, cause))?;
    let project = Uuid::parse_str(id)
        .ok()
        .filter(|project| id == project.to_string() && *project == scope.project_id())
        .ok_or_else(|| {
            error(
                headers,
                StatusCode::NOT_FOUND,
                "project_not_found",
                "Project not found.",
            )
        })?;
    Ok((scope.org_id().to_owned(), project))
}

fn envelope(query: &Query, project: Uuid) -> serde_json::Map<String, Value> {
    let mut body = serde_json::Map::new();
    body.insert("projectId".into(), json!(project.to_string()));
    body.insert("from".into(), json!(query.from_key()));
    body.insert("to".into(), json!(query.to_key()));
    body.insert("asOf".into(), json!(timestamp(Utc::now())));
    body
}

pub(super) async fn summary(
    Extension(storage): Extension<ProjectReads>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let headers = request.headers();
    if request.method() != Method::GET {
        return error(headers, StatusCode::METHOD_NOT_ALLOWED, "invalid_query", "GET required.");
    }
    let (org, project) = match scope(&storage, &request, &id).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let query = match query::summary(request.uri()) {
        Ok(query) => query,
        Err(()) => return invalid(headers),
    };
    match store::summary(&storage.pool, &org, project, &query).await {
        Ok(result) => {
            let row = result.row;
            let mut body = envelope(&query, project);
            body.insert("currency".into(), json!("USD"));
            body.insert("spend".into(), money(row.known_spend, row.complete));
            body.insert(
                "coverage".into(),
                json!({"pricedRuns":row.priced_runs,"totalRuns":row.total_runs,"complete":row.complete}),
            );
            body.insert("limits".into(), Value::Array(result.limits));
            native_json(StatusCode::OK, Value::Object(body), headers)
        }
        Err(cause) => database_error(headers, &cause),
    }
}

pub(super) async fn models(
    Extension(storage): Extension<ProjectReads>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let headers = request.headers();
    if request.method() != Method::GET {
        return error(headers, StatusCode::METHOD_NOT_ALLOWED, "invalid_query", "GET required.");
    }
    let (org, project) = match scope(&storage, &request, &id).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let query = match query::models(request.uri()) {
        Ok(query) => query,
        Err(()) => return invalid(headers),
    };
    let key = query.from_key();
    let to = query.to_key();
    let project_key = project.to_string();
    let before = match cursor::model_before(
        query.before.as_deref(),
        &project_key,
        &key,
        &to,
        query.provider.as_deref(),
    ) {
        Ok(before) => before,
        Err(()) => return invalid(headers),
    };
    match store::models(&storage.pool, &org, project, &query, before).await {
        Ok(result) => {
            let next = result
                .next
                .as_ref()
                .map(|next| {
                    cursor::model(
                        &project_key,
                        &key,
                        &to,
                        query.provider.as_deref(),
                        next,
                    )
                })
                .transpose();
            let next = match next {
                Ok(next) => next,
                Err(()) => {
                    return database_error(
                        headers,
                        &sqlx::Error::Protocol("cost cursor encoding failed".into()),
                    );
                }
            };
            let rows = result
                .rows
                .into_iter()
                .map(|row| {
                    json!({
                        "provider":row.provider,"model":row.model,"tier":"unknown",
                        "calls":row.calls,"inputTokens":null,"outputTokens":null,
                        "spend":money(row.known_spend,row.complete),
                        "coverage":{"pricedCalls":row.priced_calls,"totalCalls":row.calls,"complete":row.complete},
                        "costPerOutcomePoint":null
                    })
                })
                .collect();
            let mut body = envelope(&query, project);
            body.insert("models".into(), Value::Array(rows));
            body.insert("nextCursor".into(), json!(next));
            native_json(StatusCode::OK, Value::Object(body), headers)
        }
        Err(cause) => database_error(headers, &cause),
    }
}

pub(super) async fn runs(
    Extension(storage): Extension<ProjectReads>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let headers = request.headers();
    if request.method() != Method::GET {
        return error(headers, StatusCode::METHOD_NOT_ALLOWED, "invalid_query", "GET required.");
    }
    let (org, project) = match scope(&storage, &request, &id).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let query = match query::runs(request.uri()) {
        Ok(query) => query,
        Err(()) => return invalid(headers),
    };
    let from = query.from_key();
    let to = query.to_key();
    let project_key = project.to_string();
    let before = match cursor::run_before(
        query.before.as_deref(),
        &project_key,
        &from,
        &to,
        query.status.as_deref(),
    ) {
        Ok(before) => before,
        Err(()) => return invalid(headers),
    };
    match store::runs(&storage.pool, &org, project, &query, before).await {
        Ok(result) => {
            let next = result
                .next
                .as_ref()
                .map(|next| {
                    cursor::run(
                        &project_key,
                        &from,
                        &to,
                        query.status.as_deref(),
                        next,
                    )
                })
                .transpose();
            let next = match next {
                Ok(next) => next,
                Err(()) => {
                    return database_error(
                        headers,
                        &sqlx::Error::Protocol("cost cursor encoding failed".into()),
                    );
                }
            };
            let mut rows = Vec::with_capacity(result.rows.len());
            for row in result.rows {
                let (started, ended) = match (millis(row.started_at), millis(row.ended_at)) {
                    (Ok(started), Ok(ended)) => (started, ended),
                    _ => {
                        return database_error(
                            headers,
                            &sqlx::Error::Protocol("invalid stored run timestamp".into()),
                        );
                    }
                };
                rows.push(json!({
                    "runId":row.run_id,"workItemId":row.work_item_id,"status":row.status,
                    "startedAt":started,"endedAt":ended,"models":row.models,
                    "spend":money(row.known_spend,row.complete),
                    "coverage":{"pricedCalls":row.priced_calls,"totalCalls":row.total_calls,"complete":row.complete}
                }));
            }
            let mut body = envelope(&query, project);
            body.insert("runs".into(), Value::Array(rows));
            body.insert("nextCursor".into(), json!(next));
            native_json(StatusCode::OK, Value::Object(body), headers)
        }
        Err(cause) => database_error(headers, &cause),
    }
}
