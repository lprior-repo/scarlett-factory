#[path = "cost-reads/cursor.rs"]
mod cursor;
#[path = "cost-reads/query.rs"]
mod query;
#[path = "cost-reads/store.rs"]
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

use super::{ProjectReads, contract, native_json};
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

fn token(known: Option<i64>) -> Value {
    known.map_or(Value::Null, |value| Value::String(value.to_string()))
}

fn usage(
    input: Option<i64>,
    output: Option<i64>,
    cached: Option<i64>,
    reasoning: Option<i64>,
    known_calls: i64,
    total_calls: i64,
) -> Value {
    let unknown_calls = total_calls.saturating_sub(known_calls);
    let coverage = if total_calls == 0 {
        "unavailable"
    } else if known_calls == total_calls {
        "complete"
    } else {
        "partial"
    };
    json!({
        "inputTokens":token(input),"outputTokens":token(output),
        "cachedInputTokens":token(cached),"reasoningTokens":token(reasoning),
        "knownCalls":known_calls,"unknownCalls":unknown_calls,"coverage":coverage
    })
}

fn provider_cost(known: Option<i64>, known_calls: i64, total_calls: i64) -> Value {
    known.map_or(Value::Null, |known| {
        json!({
            "microUsd":known.to_string(),
            "knownCalls":known_calls,
            "unknownCalls":total_calls.saturating_sub(known_calls),
            "complete":known_calls == total_calls
        })
    })
}

fn run_json(row: store::RunRow) -> Result<Value, sqlx::Error> {
    let (started, ended) = match (millis(row.started_at), millis(row.ended_at)) {
        (Ok(started), Ok(ended)) => (started, ended),
        _ => return Err(sqlx::Error::Protocol("invalid stored run timestamp".into())),
    };
    Ok(json!({
        "runId":row.run_id,"runKind":row.run_kind,"workItemId":row.work_item_id,
        "status":row.status,"startedAt":started,"endedAt":ended,"models":row.models,
        "spend":money(row.known_spend,row.complete),
        "coverage":{"pricedCalls":row.priced_calls,"totalCalls":row.total_calls,"complete":row.complete},
        "usage":usage(
            row.input_tokens,row.output_tokens,row.cached_input_tokens,row.reasoning_tokens,
            row.known_usage_calls,row.total_usage_calls,
        ),
        "providerReportedCost":provider_cost(
            row.provider_cost,row.priced_receipt_calls,row.total_usage_calls,
        ),
        "costBasis":row.cost_basis
    }))
}

fn runs_json(query: &Query, project: Uuid, result: store::Runs, next: Option<String>) -> Result<Value, sqlx::Error> {
    let rows = result.rows.into_iter().map(run_json).collect::<Result<Vec<_>, _>>()?;
    let mut body = envelope(query, project);
    body.insert("runs".into(), Value::Array(rows));
    body.insert("nextCursor".into(), json!(next));
    body.insert("timeBasis".into(), json!("listed-run-lifetime"));
    body.insert("timeBasisDescription".into(), json!("The window selects runs by start time; each listed run includes its full lifetime spend, usage, and provider-reported cost. Summary and model totals use call time instead, so totals can differ."));
    Ok(Value::Object(body))
}

fn usage_coverage(known_calls: i64, total_calls: i64) -> Value {
    json!({
        "knownCalls":known_calls,
        "unknownCalls":total_calls.saturating_sub(known_calls),
        "complete":total_calls > 0 && known_calls == total_calls
    })
}

fn error(headers: &HeaderMap, status: StatusCode, code: &str, message: &str) -> Response {
    native_json(status, json!({"error": code, "message": message}), headers)
}

fn auth_error(headers: &HeaderMap, cause: contract::ApiError) -> Response {
    let status = cause.status();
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

fn scope<'a>(
    storage: &'a ProjectReads,
    request: &Request,
    id: &'a str,
) -> impl Future<Output = Result<(String, Uuid), Response>> + Send + use<'a> {
    let headers = request.headers().clone();
    let authorized = contract::authorize_request(&storage.pool, request);
    async move {
        let headers = &headers;
        let (_, scope) = authorized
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
    let headers = &request.headers().clone();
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
            body.insert("usage".into(), usage(
                row.input_tokens,row.output_tokens,row.cached_input_tokens,row.reasoning_tokens,
                row.known_usage_calls,row.total_usage_calls,
            ));
            body.insert("providerReportedCost".into(), provider_cost(
                row.provider_cost,row.priced_receipt_calls,row.total_usage_calls,
            ));
            body.insert("timeBasis".into(), json!("call-time"));
            body.insert("timeBasisDescription".into(), json!("Spend, usage, and provider-reported cost include calls whose own timestamps fall inside the requested window; run-list rows instead include the full lifetime cost of each listed run, so totals can differ."));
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
    let headers = &request.headers().clone();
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
                        "calls":row.calls,"inputTokens":token(row.input_tokens),
                        "outputTokens":token(row.output_tokens),
                        "cachedInputTokens":token(row.cached_input_tokens),
                        "reasoningTokens":token(row.reasoning_tokens),
                        "spend":money(row.known_spend,row.complete),
                        "coverage":{"pricedCalls":row.priced_calls,"totalCalls":row.calls,"complete":row.complete},
                        "usageCoverage":usage_coverage(row.known_usage_calls,row.total_usage_calls),
                        "providerReportedCost":provider_cost(
                            row.provider_cost,row.priced_receipt_calls,row.total_usage_calls,
                        ),
                        "costPerOutcomePoint":null
                    })
                })
                .collect();
            let mut body = envelope(&query, project);
            body.insert("models".into(), Value::Array(rows));
            body.insert("nextCursor".into(), json!(next));
            body.insert("timeBasis".into(), json!("call-time"));
            body.insert("timeBasisDescription".into(), json!("Spend, usage, and provider-reported cost include calls whose own timestamps fall inside the requested window; run-list rows instead include the full lifetime cost of each listed run, so totals can differ."));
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
    let headers = &request.headers().clone();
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
        query.run_kind.as_deref(),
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
                        query.run_kind.as_deref(),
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
            match runs_json(&query, project, result, next) {
                Ok(body) => native_json(StatusCode::OK, body, headers),
                Err(cause) => database_error(headers, &cause),
            }
        }
        Err(cause) => database_error(headers, &cause),
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    fn query() -> Query {
        Query {
            from: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
            to: Utc.with_ymd_and_hms(2026, 1, 2, 0, 0, 0).unwrap(),
            provider: None,
            status: None,
            run_kind: None,
            before: None,
            limit: 50,
        }
    }

    fn row(
        run_id: &str,
        run_kind: &str,
        work_item_id: Option<&str>,
        started_at: i64,
        ended_at: Option<i64>,
    ) -> store::RunRow {
        store::RunRow {
            run_id: run_id.to_owned(),
            run_kind: run_kind.to_owned(),
            work_item_id: work_item_id.map(str::to_owned),
            status: if ended_at.is_some() { "success" } else { "running" }.to_owned(),
            started_at: Some(started_at),
            ended_at,
            cursor_at: Utc.timestamp_millis_opt(started_at).unwrap(),
            models: json!([]),
            total_calls: 0,
            priced_calls: 0,
            known_spend: None,
            complete: false,
            cost_basis: "unavailable".to_owned(),
            input_tokens: None,
            output_tokens: None,
            cached_input_tokens: None,
            reasoning_tokens: None,
            known_usage_calls: 0,
            total_usage_calls: 0,
            undated_usage_calls: 0,
            priced_receipt_calls: 0,
            provider_cost: None,
        }
    }

    #[test]
    fn runs_response_matches_shared_native_fixture() {
        let mut factory = row(
            "factory-kickoff:ab100000-0000-4000-8000-000000000111:1",
            "factory",
            Some("ab100000-0000-4000-8000-000000000201"),
            1_767_229_200_000,
            Some(1_767_229_500_000),
        );
        factory.models = json!(["example-model"]);
        factory.total_calls = 1;
        factory.priced_calls = 1;
        factory.known_spend = Some(1250);
        factory.complete = true;
        factory.cost_basis = "ledger".to_owned();
        factory.input_tokens = Some(1000);
        factory.output_tokens = Some(200);
        factory.cached_input_tokens = Some(100);
        factory.known_usage_calls = 1;
        factory.total_usage_calls = 1;
        factory.priced_receipt_calls = 1;
        factory.provider_cost = Some(1200);
        let mut workflow = row(
            "ab100000-0000-4000-8000-000000000102",
            "workflow",
            None,
            1_767_232_800_000,
            None,
        );
        workflow.cost_basis = "provider".to_owned();
        workflow.output_tokens = Some(50);
        workflow.known_usage_calls = 1;
        workflow.total_usage_calls = 2;
        let actual = runs_json(
            &query(),
            Uuid::parse_str("ab100000-0000-4000-8000-000000000001").unwrap(),
            store::Runs { rows: vec![factory, workflow], next: None },
            None,
        )
        .unwrap();
        let mut expected: Value = serde_json::from_str(include_str!(
            "../../../../scarlett-native/fixtures/cost-runs.json"
        ))
        .unwrap();
        expected["asOf"] = actual["asOf"].clone();
        assert_eq!(actual, expected);
    }

    #[test]
    fn unknown_provider_cost_is_not_reported_as_zero() {
        assert_eq!(provider_cost(None, 0, 1), Value::Null);
        assert_eq!(
            provider_cost(Some(0), 1, 2),
            json!({"microUsd":"0","knownCalls":1,"unknownCalls":1,"complete":false})
        );
    }
}
