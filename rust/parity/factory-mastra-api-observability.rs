//! Native read-only observability and log route contract for the shipped Factory.
//!
//! Scarlett configures `PgFactoryStorage` (`src/mastra/index.ts:139`). Mastra PG
//! implements its observability domain in `node_modules/@mastra/pg/dist/index.js`
//! (class `ObservabilityPG`, lines 16734-16750) using `mastra_ai_spans`
//! (`@mastra/core/dist/constants-CFWgIaqA.js:1284`). The shipped server has no
//! observability store domain: `observability-shared.js:100-105` returns 501 before
//! reading spans. Scores are available separately; log transports are empty here.
//! Route inventory is grounded in `@mastra/server/dist/observability-*.js` (GET
//! trace/detail routes and scores by span) plus
//! `@mastra/server/dist/server/handlers/observability-shared.js:546-756` and
//! `@mastra/server/dist/logs-*.js`. The pinned deployer carries server under
//! `@mastra/deployer/node_modules/@mastra/server/dist/`.

use axum::{
    body::to_bytes,
    extract::{Request, State},
    http::{Method, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};

use super::{Original, native_json, original};

const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const QUERY_BODY_LIMIT: usize = 262_144;

pub(super) async fn handle(State(original): State<Original>, request: Request) -> Response {
    let path = request.uri().path().to_owned();
    if request.method() == Method::POST && is_query_only_path(&path) {
        let headers = request.headers().clone();
        let body = match to_bytes(request.into_body(), QUERY_BODY_LIMIT).await {
            Ok(body) => body,
            Err(_) => {
                return native_json(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    json!({"error":"Invalid request body"}),
                    &headers,
                );
            }
        };
        let (status, payload) = query_error(&path, body.as_ref() == b"{}");
        return native_json(status, payload, &headers);
    }
    if request.method() != Method::GET {
        return original::proxy(State(original), request).await;
    }
    let headers = request.headers();
    if headers.contains_key(header::ORIGIN) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            headers,
        );
    }
    if path == "/api/logs/transports" {
        return native_json(StatusCode::OK, json!({"transports":[]}), headers);
    }
    if (path == "/api/logs" || log_run_path(&path))
        && !query_has(request.uri().query(), "transportId")
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":[{"field":"transportId","message":"Invalid input: expected string, received undefined"}]}),
            headers,
        );
    }
    if path == "/api/logs" || log_run_path(&path) {
        return native_json(StatusCode::OK, log_list(request.uri().query()), headers);
    }
    if is_score_path(&path) {
        return native_json(StatusCode::OK, score_list(request.uri().query()), headers);
    }
    if path == "/api/observability/capabilities" {
        return native_json(StatusCode::OK, capabilities(), headers);
    }
    if path == "/api/observability/discovery/metric-label-keys"
        && !query_has(request.uri().query(), "metricName")
    {
        return missing_params(
            &[(
                "metricName",
                "Invalid input: expected string, received undefined",
            )],
            headers,
        );
    }
    if path == "/api/observability/discovery/metric-label-values"
        && (!query_has(request.uri().query(), "metricName")
            || !query_has(request.uri().query(), "labelKey"))
    {
        return missing_params(
            &[
                (
                    "metricName",
                    "Invalid input: expected string, received undefined",
                ),
                (
                    "labelKey",
                    "Invalid input: expected string, received undefined",
                ),
            ],
            headers,
        );
    }
    if is_observability_path(&path) {
        return observability_unavailable(request.uri().query(), headers);
    }
    original::proxy(State(original), request).await
}

fn log_run_path(path: &str) -> bool {
    path.strip_prefix("/api/logs/")
        .is_some_and(|suffix| !suffix.is_empty() && !suffix.contains('/'))
}

fn is_query_only_path(path: &str) -> bool {
    matches!(
        path,
        "/api/observability/traces/query"
            | "/api/observability/traces/aggregate"
            | "/api/observability/threads/query"
            | "/api/observability/spans/query"
            | "/api/observability/spans/aggregate"
            | "/api/observability/traces/query/fields"
            | "/api/observability/traces/query/values"
            | "/api/observability/scores/aggregate"
            | "/api/observability/scores/breakdown"
            | "/api/observability/scores/timeseries"
            | "/api/observability/scores/percentiles"
            | "/api/observability/feedback/aggregate"
            | "/api/observability/feedback/breakdown"
            | "/api/observability/feedback/timeseries"
            | "/api/observability/feedback/percentiles"
            | "/api/observability/metrics/aggregate"
            | "/api/observability/metrics/breakdown"
            | "/api/observability/metrics/timeseries"
            | "/api/observability/metrics/percentiles"
    )
}

fn query_error(path: &str, is_empty_object: bool) -> (StatusCode, Value) {
    if !is_empty_object {
        return (
            StatusCode::NOT_IMPLEMENTED,
            json!({"error":DOMAIN_UNAVAILABLE}),
        );
    }
    match path {
        "/api/observability/traces/query" => trace_query_error(
            "Invalid input: expected object, received undefined",
            "The trace query is invalid",
        ),
        "/api/observability/threads/query" => {
            trace_query_error("Invalid input", "The trace query is invalid")
        }
        "/api/observability/spans/query" => trace_query_error(
            "Invalid input: expected object, received undefined",
            "The span query is invalid",
        ),
        "/api/observability/traces/query/fields" | "/api/observability/traces/query/values" => {
            trace_query_error(
                "Invalid input: expected object, received undefined",
                "The trace query is invalid",
            )
        }
        "/api/observability/traces/aggregate" => trace_query_error(
            "The value does not match the trace-aggregate request contract",
            "The trace aggregate query is invalid",
        ),
        "/api/observability/spans/aggregate" => trace_query_error(
            "The value does not match the span-aggregate request contract",
            "The span aggregate query is invalid",
        ),
        _ => (
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"root","message":"Invalid input: expected object, received undefined"}]}),
        ),
    }
}

fn trace_query_error(issue_message: &str, message: &str) -> (StatusCode, Value) {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        json!({
            "code":"TRACE_QUERY_INVALID",
            "issues":[{"code":"invalid_request","message":issue_message,"path":[]}],
            "message":message
        }),
    )
}

fn is_observability_path(path: &str) -> bool {
    if matches!(
        path,
        "/api/observability/traces"
            | "/api/observability/traces/light"
            | "/api/observability/branches"
            | "/api/observability/logs"
            | "/api/observability/metrics"
            | "/api/observability/scores"
            | "/api/observability/feedback"
            | "/api/observability/capabilities"
            | "/api/observability/discovery/metric-names"
            | "/api/observability/discovery/metric-label-keys"
            | "/api/observability/discovery/metric-label-values"
            | "/api/observability/discovery/entity-types"
            | "/api/observability/discovery/entity-names"
            | "/api/observability/discovery/service-names"
            | "/api/observability/discovery/environments"
            | "/api/observability/discovery/tags"
    ) {
        return true;
    }
    let Some(suffix) = path.strip_prefix("/api/observability/traces/") else {
        return single_id_path(path, "/api/observability/scores/")
            || single_id_path(path, "/api/observability/feedback/");
    };
    let parts = suffix.split('/').collect::<Vec<_>>();
    matches!(
        parts.as_slice(),
        [_] | [_, "light"]
            | [_, "trajectory"]
            | [_, "spans", _]
            | [_, "branches", _]
            | [_, _, "scores"]
    )
}
fn single_id_path(path: &str, prefix: &str) -> bool {
    path.strip_prefix(prefix)
        .is_some_and(|suffix| !suffix.is_empty() && !suffix.contains('/'))
}

fn capabilities() -> Value {
    json!({
        "capabilities": {
            "aggregateTimeToFirstMeasures": false, "deltaPolling": false,
            "discovery": {
                "entityNames": false, "entityTypes": false, "environments": false,
                "metrics": false, "serviceNames": false, "tags": false
            },
            "feedback": false, "feedbackReplacement": false, "logs": false,
            "metrics": false, "spanAggregate": false,
            "spanAggregateModelDimensions": false, "spanAggregateTokenSearch": false,
            "spanQuery": false, "spanQueryContextFields": false,
            "spanQueryDurationSort": false, "spanQueryModelFields": false,
            "spanQueryModelProviderSort": false, "spanQueryOutcomeFields": false,
            "spanQueryTokenSearch": false, "threadQuery": false, "threadQueryRows": false,
            "traceAggregate": false, "traceAggregateTokenSearch": false,
            "traceQuery": false, "traceQueryAggregatedRoots": false,
            "traceQueryContextFields": false, "traceQueryContextIds": false,
            "traceQueryDiscovery": false, "traceQueryOutcomeFields": false,
            "traceQueryRootDuration": false, "traceQueryRootEntityId": false,
            "traceQueryRootSpanFields": false, "traceQueryTenantScope": false,
            "traceQueryTimeToFirstChunk": false, "traceQueryTimeToFirstChunkSort": false,
            "traceQueryTimeToFirstToken": false, "traceQueryTimeToFirstTokenSort": false,
            "traceQueryTokenSearch": false
        },
        "observabilityStorageType": null
    })
}

fn missing_params(fields: &[(&str, &str)], headers: &axum::http::HeaderMap) -> Response {
    let issues = fields
        .iter()
        .map(|(field, message)| json!({"field": field, "message": message}))
        .collect::<Vec<_>>();
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid query parameters","issues":issues}),
        headers,
    )
}

fn is_score_path(path: &str) -> bool {
    path.strip_prefix("/api/observability/traces/")
        .is_some_and(|suffix| {
            matches!(
                suffix.split('/').collect::<Vec<_>>().as_slice(),
                [_, _, "scores"]
            )
        })
}

fn score_list(query: Option<&str>) -> Value {
    let page = query_value(query, "page")
        .and_then(|value| value.parse::<u64>().ok())
        .map_or(0, |value| value);
    let per_page = query_value(query, "perPage")
        .and_then(|value| value.parse::<u64>().ok())
        .map_or(10, |value| value);
    json!({"pagination":{"hasMore":false,"page":page,"perPage":per_page,"total":0},"scores":[]})
}

fn observability_unavailable(query: Option<&str>, headers: &axum::http::HeaderMap) -> Response {
    if query_has(query, "limit") && !query_has_value(query, "mode", "delta") {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":[{"field":"limit","message":"`limit` is only allowed when `mode=delta`"}]}),
            headers,
        );
    }
    native_json(
        StatusCode::NOT_IMPLEMENTED,
        json!({"error":DOMAIN_UNAVAILABLE}),
        headers,
    )
}

fn log_list(query: Option<&str>) -> Value {
    let page = query_value(query, "page")
        .and_then(|value| value.parse::<u64>().ok())
        .map_or(1, |value| value);
    let per_page = query_value(query, "perPage")
        .and_then(|value| value.parse::<u64>().ok())
        .map_or(100, |value| value);
    json!({"hasMore": false, "logs": [], "page": page, "perPage": per_page, "total": 0})
}

fn query_has(query: Option<&str>, key: &str) -> bool {
    query_value(query, key).is_some()
}

fn query_has_value(query: Option<&str>, key: &str, expected: &str) -> bool {
    query_value(query, key).is_some_and(|value| value == expected)
}

fn query_value<'a>(query: Option<&'a str>, key: &str) -> Option<&'a str> {
    query?
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find_map(|(name, value)| (name == key).then_some(value))
}
