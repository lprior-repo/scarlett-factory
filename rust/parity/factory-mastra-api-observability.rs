use axum::{
    body::to_bytes,
    extract::{Request, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use super::{Original, native_json, observability_numeric_aggregate::Signal};

#[path = "factory-observability-media.rs"]
pub(super) mod media;

pub(super) const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
pub(super) const QUERY_BODY_LIMIT: usize = 262_144;

pub(super) async fn handle(
    State(_original): State<Original>,
    axum::Extension(storage): axum::Extension<super::ProjectReads>,
    request: Request,
) -> Response {
    let path = request.uri().path().to_owned();
    if request.method() == Method::DELETE {
        use super::observability_signal_delete::Kind;
        let kind = match path.as_str() {
            "/api/observability/scores" => Kind::Score,
            "/api/observability/feedback" => Kind::Feedback,
            _ => return not_found(),
        };
        return delete_signals(&storage.pool, request, kind).await;
    }
    if request.method() == Method::POST && path == "/api/observability/traces/delete" {
        return delete_traces(&storage.pool, request).await;
    }
    if request.method() == Method::POST && is_query_only_path(&path) {
        let headers = request.headers().clone();
        let local = local_enabled(&request);
        let trace_auth = (path == "/api/observability/traces/query")
            .then(|| super::factory_request_auth::resolve_request_auth(&request));
        let span_auth = (path == "/api/observability/spans/query")
            .then(|| super::factory_request_auth::resolve_request_auth(&request).ok())
            .flatten();
        let (parts, body) = request.into_parts();
        let body = match to_bytes(body, QUERY_BODY_LIMIT).await {
            Ok(body) => body,
            Err(_) => {
                return native_json(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    json!({"error": if path == "/api/observability/traces/aggregate"
                        || path == "/api/observability/traces/query/fields"
                        || path == "/api/observability/traces/query/values"
                    {
                        "Request body too large"
                    } else {
                        "Invalid request body"
                    }}),
                    &headers,
                );
            }
        };
        if path == "/api/observability/traces/query" {
            let Some(Ok(auth)) = trace_auth else {
                return native_json(
                    StatusCode::UNAUTHORIZED,
                    json!({"error":"unauthorized"}),
                    &headers,
                );
            };
            return completed_trace_query(&storage.pool, &headers, body, local, &auth).await;
        }
        if path == "/api/observability/spans/query" {
            return super::factory_mastra_api_observability_span_query::spans_query(
                &storage.pool,
                &body,
                span_auth.as_ref(),
                local,
                &headers,
            )
            .await;
        }
        let numeric = match path.as_str() {
            "/api/observability/metrics/aggregate" => Some(Signal::Metric),
            "/api/observability/feedback/aggregate" => Some(Signal::Feedback),
            _ => None,
        };
        if let Some(signal) = numeric {
            let parsed = match media::parse(&headers, body).await {
                Ok(parsed) => parsed,
                Err(error) => return media::bad_request(&headers, error),
            };
            return match super::observability_numeric_aggregate_query::handle(
                &storage.pool,
                signal,
                parsed,
                parts.uri.query(),
                local,
            )
            .await
            {
                Ok((status, payload)) => {
                    let mut body = String::new();
                    mastra_contracts::js_json::write_js_value(&payload, &mut body);
                    super::native_raw_json(status, body, &headers)
                }
                Err(error) => {
                    tracing::warn!(%error, kind = signal.kind(), "Numeric observability aggregate failed");
                    native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":error.public_message()}),
                        &headers,
                    )
                }
            };
        }
        if path == "/api/observability/scores/aggregate" {
            let parsed = match media::parse(&headers, body).await {
                Ok(parsed) => parsed,
                Err(error) => return media::bad_request(&headers, error),
            };
            return match super::observability_score_aggregate::handle(
                &storage.pool,
                parts.uri.query(),
                parsed,
                local,
            )
            .await
            {
                Ok((status, payload)) => {
                    let mut body = String::new();
                    mastra_contracts::js_json::write_js_value(&payload, &mut body);
                    super::native_raw_json(status, body, &headers)
                }
                Err(error) => {
                    use super::observability_numeric_aggregate::AggregateError;
                    tracing::warn!(%error, "Score aggregate failed");
                    let message = match error {
                        AggregateError::Database { .. } | AggregateError::Deadline(_) => {
                            "Score aggregate failed".to_owned()
                        }
                        error => error.public_message(),
                    };
                    native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":message}),
                        &headers,
                    )
                }
            };
        }
        if path == "/api/observability/scores/percentiles" {
            let parsed = match media::parse(&headers, body).await {
                Ok(parsed) => parsed,
                Err(error) => return media::bad_request(&headers, error),
            };
            return match super::observability_score_percentiles::handle(
                &storage.pool,
                parts.uri.query(),
                parsed,
                local,
            )
            .await
            {
                Ok((status, body)) => super::native_raw_json(status, body, &headers),
                Err(error) => {
                    use super::observability_numeric_aggregate::AggregateError;
                    tracing::warn!(%error, "Score percentiles failed");
                    let message = match error {
                        AggregateError::Database { .. } | AggregateError::Deadline(_) => {
                            "Score percentiles failed".to_owned()
                        }
                        error => error.public_message(),
                    };
                    native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error": message}),
                        &headers,
                    )
                }
            };
        }
        if path == "/api/observability/metrics/percentiles" {
            let parsed = match media::parse(&headers, body).await {
                Ok(parsed) => parsed,
                Err(error) => return media::bad_request(&headers, error),
            };
            return match super::observability_metric_percentiles::handle(
                &storage.pool,
                parsed,
                local,
            )
            .await
            {
                Ok((status, body)) => super::native_raw_json(status, body, &headers),
                Err(error) => {
                    use super::observability_numeric_aggregate::AggregateError;
                    tracing::warn!(%error, "Metric percentiles failed");
                    let message = match error {
                        AggregateError::Database { .. } | AggregateError::Deadline(_) => {
                            "Metric percentiles failed".to_owned()
                        }
                        error => error.public_message(),
                    };
                    native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error": message}),
                        &headers,
                    )
                }
            };
        }
        if path == "/api/observability/feedback/timeseries" {
            let parsed = match media::parse(&headers, body).await {
                Ok(parsed) => parsed,
                Err(error) => return media::bad_request(&headers, error),
            };
            let process_time_zone = std::env::var_os("TZ");
            let process_time_zone = process_time_zone
                .as_ref()
                .map(|zone| zone.to_str().unwrap_or(""));
            #[cfg(test)]
            let process_time_zone = parts
                .extensions
                .get::<super::observability_feedback_timeseries::FeedbackTimeSeriesZone>()
                .map(|zone| zone.0)
                .or(process_time_zone);
            return match super::observability_feedback_timeseries::handle(
                &storage.pool,
                parts.uri.query(),
                parsed,
                local,
                process_time_zone,
            )
            .await
            {
                Ok((status, body)) => super::native_raw_json(status, body, &headers),
                Err(error) => {
                    use super::observability_numeric_aggregate::AggregateError;
                    tracing::warn!(%error, "Feedback time series failed");
                    let (status, message) = match error {
                        AggregateError::Database { .. } => (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Feedback time series failed".to_owned(),
                        ),
                        AggregateError::Readiness(_) | AggregateError::Deadline(_) => {
                            (StatusCode::SERVICE_UNAVAILABLE, error.public_message())
                        }
                        error => (StatusCode::INTERNAL_SERVER_ERROR, error.public_message()),
                    };
                    native_json(status, json!({"error": message}), &headers)
                }
            };
        }
        if path == "/api/observability/scores/timeseries" {
            let parsed = match media::parse(&headers, body).await {
                Ok(parsed) => parsed,
                Err(error) => return media::bad_request(&headers, error),
            };
            let process_time_zone = std::env::var_os("TZ");
            let process_time_zone = process_time_zone
                .as_ref()
                .map(|zone| zone.to_str().unwrap_or(""));
            #[cfg(test)]
            let process_time_zone = parts
                .extensions
                .get::<super::observability_score_timeseries::ScoreTimeSeriesZone>()
                .map(|zone| zone.0)
                .or(process_time_zone);
            return match super::observability_score_timeseries::handle(
                &storage.pool,
                parts.uri.query(),
                parsed,
                local,
                process_time_zone,
            )
            .await
            {
                Ok((status, body)) => super::native_raw_json(status, body, &headers),
                Err(error) => {
                    use super::observability_numeric_aggregate::AggregateError;
                    tracing::warn!(%error, "Score time series failed");
                    let (status, message) = match error {
                        AggregateError::Database { .. } => (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Score time series failed".to_owned(),
                        ),
                        AggregateError::Readiness(_) | AggregateError::Deadline(_) => {
                            (StatusCode::SERVICE_UNAVAILABLE, error.public_message())
                        }
                        error => (StatusCode::INTERNAL_SERVER_ERROR, error.public_message()),
                    };
                    native_json(status, json!({"error": message}), &headers)
                }
            };
        }
        if path == "/api/observability/traces/aggregate" {
            let parsed = match media::parse(&headers, body).await {
                Ok(parsed) => parsed,
                Err(error) => return media::bad_request(&headers, error),
            };
            use super::observability_trace_query::Reply;
            return match super::factory_observability_trace_aggregate::handle(
                &storage.pool,
                parsed,
                local,
            )
            .await
            {
                Ok(Reply::Json(status, payload)) => native_json(status, payload, &headers),
                Ok(Reply::Encoded(payload)) => {
                    super::native_raw_json(StatusCode::OK, payload, &headers)
                }
                Err(message) => {
                    tracing::warn!(%message, "Trace aggregate failed");
                    native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"Error aggregating traces"}),
                        &headers,
                    )
                }
            };
        }
        if matches!(
            path.as_str(),
            "/api/observability/traces/query/fields" | "/api/observability/traces/query/values"
        ) {
            let parsed_media = match media::parse(&headers, body).await {
                Ok(parsed_media) => parsed_media,
                Err(reason) => {
                    tracing::warn!(%reason, "Trace discovery body rejected");
                    return native_json(
                        StatusCode::BAD_REQUEST,
                        json!({"error": "Invalid request body", "issues": [{"field": "body", "message": reason}]}),
                        &headers,
                    );
                }
            };
            let outcome = super::observability_trace_field_discovery::handle(
                &storage.pool,
                parsed_media,
                &path,
                local,
            )
            .await;
            return match outcome {
                Ok((status, payload)) => native_json(status, payload, &headers),
                Err(message) => {
                    tracing::warn!(%message, "Trace discovery failed");
                    native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"Error executing trace query"}),
                        &headers,
                    )
                }
            };
        }
        if path == "/api/observability/scores/breakdown" {
            let parsed = match media::parse(&headers, body).await {
                Ok(parsed) => parsed,
                Err(error) => return media::bad_request(&headers, error),
            };
            return match super::observability_score_breakdown::handle(
                &storage.pool,
                parts.uri.query(),
                parsed,
                local,
            )
            .await
            {
                Ok((status, payload)) => super::native_raw_json(status, payload, &headers),
                Err(error) => {
                    use super::observability_numeric_aggregate::AggregateError;
                    tracing::warn!(%error, "Score breakdown failed");
                    let message = match error {
                        AggregateError::Database { .. } | AggregateError::Deadline(_) => {
                            "Score breakdown failed".to_owned()
                        }
                        error => error.public_message(),
                    };
                    native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error": message}),
                        &headers,
                    )
                }
            };
        }
        if path == "/api/observability/feedback/breakdown" {
            let parsed = match media::parse(&headers, body).await {
                Ok(parsed) => parsed,
                Err(error) => return media::bad_request(&headers, error),
            };
            return match super::observability_feedback_breakdown::handle(
                &storage.pool,
                parsed,
                local,
            )
            .await
            {
                Ok((status, payload)) => super::native_raw_json(status, payload, &headers),
                Err(error) => {
                    use super::observability_numeric_aggregate::AggregateError;
                    tracing::warn!(%error, "Feedback breakdown failed");
                    let message = match error {
                        AggregateError::Database { .. } | AggregateError::Deadline(_) => {
                            "Feedback breakdown failed".to_owned()
                        }
                        error => error.public_message(),
                    };
                    native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error": message}),
                        &headers,
                    )
                }
            };
        }
        if path == "/api/observability/feedback/percentiles" {
            let parsed = match media::parse(&headers, body).await {
                Ok(parsed) => parsed,
                Err(error) => return media::bad_request(&headers, error),
            };
            return match super::observability_feedback_percentiles::handle(
                &storage.pool,
                parsed,
                local,
            )
            .await
            {
                Ok((status, body)) => super::native_raw_json(status, body, &headers),
                Err(error) => {
                    use super::observability_numeric_aggregate::AggregateError;
                    tracing::warn!(%error, "Feedback percentiles failed");
                    let message = match error {
                        AggregateError::Database { .. } | AggregateError::Deadline(_) => {
                            "Feedback percentiles failed".to_owned()
                        }
                        error => error.public_message(),
                    };
                    native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error": message}),
                        &headers,
                    )
                }
            };
        }
        if matches!(
            path.as_str(),
            "/api/observability/metrics/breakdown" | "/api/observability/metrics/timeseries"
        ) {
            use super::observability_numeric_aggregate::AggregateError;

            let parsed = match media::parse(&headers, body).await {
                Ok(parsed) => parsed,
                Err(error) => return media::bad_request(&headers, error),
            };
            let zone = std::env::var_os("TZ");
            let zone = zone.as_ref().map(|zone| zone.to_str().unwrap_or(""));
            let (outcome, failure) = if path.ends_with("/timeseries") {
                (
                    super::observability_metric_timeseries::handle(
                        &storage.pool,
                        parts.uri.query(),
                        parsed,
                        local,
                        zone,
                    )
                    .await
                    .map(|(status, body)| (status, body.into_bytes())),
                    "Metric time series failed",
                )
            } else {
                (
                    super::observability_metric_breakdown::handle(
                        &storage.pool,
                        parsed,
                        local,
                        zone,
                    )
                    .await,
                    "Metric breakdown failed",
                )
            };
            return match outcome {
                Ok((status, body)) => super::native_raw_json(status, body, &headers),
                Err(error) => {
                    tracing::warn!(%error, "{failure}");
                    let (status, message) = match error {
                        AggregateError::Database { .. } => {
                            (StatusCode::INTERNAL_SERVER_ERROR, failure.to_owned())
                        }
                        AggregateError::Readiness(_) => {
                            (StatusCode::SERVICE_UNAVAILABLE, error.public_message())
                        }
                        AggregateError::Deadline(_) => {
                            (StatusCode::SERVICE_UNAVAILABLE, failure.to_owned())
                        }
                        error => (StatusCode::INTERNAL_SERVER_ERROR, error.public_message()),
                    };
                    native_json(status, json!({"error": message}), &headers)
                }
            };
        }
        let (status, payload) = query_error(&path, body.as_ref() == b"{}");
        return native_json(status, payload, &headers);
    }
    let local = local_enabled(&request);
    if request.method() == Method::PATCH
        && let Some(id) = feedback_review_id(&path)
    {
        return update_feedback_review(&storage.pool, request, id, local).await;
    }
    let headers = request.headers();
    if let Some((trace, span)) = score_path(&path) {
        if !matches!(*request.method(), Method::GET | Method::HEAD) {
            return not_found();
        }
        return super::factory_mastra_api_scores::list_span(&storage.pool, request, trace, span)
            .await;
    }
    if path == "/api/observability/capabilities" {
        let mut info = capabilities();
        if local {
            info["observabilityStorageType"] = json!("pg");
            let flags = &mut info["capabilities"];
            // Metric and feedback flags advertise the full analytics families,
            // not merely the presence of stored records and list endpoints.
            flags["logs"] = json!(true);
            flags["deltaPolling"] = json!(true);
            flags["traceAggregate"] = json!(true);
            flags["aggregateTimeToFirstMeasures"] = json!(true);
            flags["traceQueryDiscovery"] = json!(true);
            if let Some(discovery) = flags["discovery"].as_object_mut() {
                for value in discovery.values_mut() {
                    *value = json!(true);
                }
            }
        }
        return native_json(StatusCode::OK, info, headers);
    }
    if matches!(*request.method(), Method::GET | Method::HEAD)
        && super::observability_discovery::is_metric_discovery(&path)
    {
        let pool = local.then_some(&storage.pool);
        return match super::observability_discovery::read_metric(pool, &path, request.uri().query())
            .await
        {
            Ok((status, body)) => native_json(status, body, headers),
            Err(error) => {
                tracing::warn!(%error, "Metric discovery failed");
                native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Observability read failed"}),
                    headers,
                )
            }
        };
    }
    if is_observability_path(&path) {
        let query = request.uri().query();
        if let Some(validation_error) = validate_pagination_and_filters(query, headers) {
            return validation_error;
        }
        if local && (request.method() == Method::GET || request.method() == Method::HEAD) {
            let pool = &storage.pool;
            let delta = query.is_some_and(is_delta_query);
            let trace_delta = delta
                && matches!(
                    path.as_str(),
                    "/api/observability/traces" | "/api/observability/traces/light"
                );
            let signal_delta = delta
                && matches!(
                    path.as_str(),
                    "/api/observability/logs"
                        | "/api/observability/metrics"
                        | "/api/observability/scores"
                        | "/api/observability/feedback"
                );
            if !trace_delta && !signal_delta {
                if query_has_value(query, "mode", "delta") {
                    return native_json(
                        StatusCode::NOT_IMPLEMENTED,
                        json!({"error":"Delta polling is not supported by the local store"}),
                        headers,
                    );
                }
                if query_has(query, "limit") {
                    return observability_unavailable(query, headers);
                }
            }
            let query = query.unwrap_or_default();
            let result = if trace_delta {
                super::observability_traces::read_delta(pool, query, path.ends_with("/light")).await
            } else if signal_delta {
                super::observability_signal_delta::read_delta(pool, &path, query).await
            } else if path.starts_with("/api/observability/discovery/") {
                super::observability_discovery::read(pool, &path, query).await
            } else if path.starts_with("/api/observability/traces")
                || path == "/api/observability/branches"
            {
                super::observability_traces::read(pool, &path, query).await
            } else {
                super::observability_events::read(pool, &path, query).await
            };
            return match result {
                Ok((status, body)) => native_json(status, body, headers),
                Err(error) => {
                    tracing::warn!(%error, "Observability read failed");
                    native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"Observability read failed"}),
                        headers,
                    )
                }
            };
        }
        return observability_unavailable(query, headers);
    }
    not_found()
}
fn local_enabled(_request: &Request) -> bool {
    let local = super::observability_store::enabled();
    #[cfg(test)]
    let local = local
        || _request
            .extensions()
            .get::<super::observability_store::LocalObservabilityForTest>()
            .is_some();
    local
}

async fn completed_trace_query(
    pool: &sqlx::PgPool,
    headers: &axum::http::HeaderMap,
    body: axum::body::Bytes,
    local: bool,
    auth: &super::factory_request_auth::RequestAuth,
) -> Response {
    let parsed = match media::parse_trace_query(headers, body).await {
        Ok(parsed) => parsed,
        Err(error) => return media::bad_request(headers, error),
    };
    use super::observability_trace_query::{Reply, handle};
    match handle(pool, parsed, local, auth).await {
        Ok(Reply::Json(status, body)) => native_json(status, body, headers),
        Ok(Reply::Encoded(body)) => super::native_raw_json(StatusCode::OK, body, headers),
        Err(error) => {
            tracing::warn!(%error, "Completed trace query failed");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error querying traces"}),
                headers,
            )
        }
    }
}

async fn delete_signals(
    pool: &sqlx::PgPool,
    request: Request,
    kind: super::observability_signal_delete::Kind,
) -> Response {
    let local = local_enabled(&request);
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let Ok(bytes) = to_bytes(body, super::factory_mastra_api_gate::DEFAULT_BODY_LIMIT).await else {
        return native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
            headers,
        );
    };
    let parsed = match media::parse(headers, bytes).await {
        Ok(parsed) => parsed,
        Err(error) => return media::bad_request(headers, error),
    };
    match super::observability_signal_delete::handle(pool, parsed, local, kind).await {
        Ok((status, payload)) => native_json(status, payload, headers),
        Err(error) => {
            tracing::warn!(%error, "Signal deletion failed");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error deleting signals"}),
                headers,
            )
        }
    }
}

async fn delete_traces(pool: &sqlx::PgPool, request: Request) -> Response {
    let local = local_enabled(&request);
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let Ok(bytes) = to_bytes(body, QUERY_BODY_LIMIT).await else {
        return native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
            headers,
        );
    };
    let parsed = match media::parse(headers, bytes).await {
        Ok(parsed) => parsed,
        Err(error) => return media::bad_request(headers, error),
    };
    match super::observability_trace_delete::handle(pool, parsed, local).await {
        Ok((status, payload)) => native_json(status, payload, headers),
        Err(error) => {
            tracing::warn!(%error, "Trace cascade failed");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error deleting traces"}),
                headers,
            )
        }
    }
}

fn feedback_review_id(path: &str) -> Option<&str> {
    path.strip_prefix("/api/observability/feedback/")?
        .strip_suffix("/review-status")
        .filter(|id| !id.is_empty() && !id.contains('/'))
}

async fn update_feedback_review(
    pool: &sqlx::PgPool,
    request: Request,
    id: &str,
    local: bool,
) -> Response {
    use super::observability_feedback_review as feedback;

    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    if !local {
        return native_json(
            StatusCode::NOT_IMPLEMENTED,
            json!({"error":DOMAIN_UNAVAILABLE}),
            headers,
        );
    }
    let Ok(body) = to_bytes(body, feedback::BODY_LIMIT).await else {
        return native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
            headers,
        );
    };
    let id = super::hono_decode_component(id);
    match feedback::handle(pool, &id, &body).await {
        Ok((status, body)) => native_json(status, body, headers),
        Err(error) => {
            tracing::warn!(%error, "Feedback review update failed");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Feedback review update failed"}),
                headers,
            )
        }
    }
}

fn not_found() -> Response {
    let mut response = (StatusCode::NOT_FOUND, "404 Not Found").into_response();
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/plain; charset=UTF-8"),
    );
    response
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
        [_] | [_, "light"] | [_, "trajectory"] | [_, "spans", _] | [_, "branches", _]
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

fn score_path(path: &str) -> Option<(&str, &str)> {
    let (trace, span) = path
        .strip_prefix("/api/observability/traces/")?
        .strip_suffix("/scores")?
        .split_once('/')?;
    (!trace.is_empty() && !span.is_empty() && !span.contains('/')).then_some((trace, span))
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

fn is_delta_query(query: &str) -> bool {
    form_urlencoded::parse(query.as_bytes())
        .filter(|(name, _)| name == "mode")
        .map(|(_, value)| value)
        .last()
        .is_some_and(|mode| mode == "delta")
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

fn validate_pagination_and_filters(
    query: Option<&str>,
    headers: &axum::http::HeaderMap,
) -> Option<Response> {
    let mut issues = Vec::new();

    if let Some(page_str) = query_value(query, "page") {
        match page_str.parse::<i64>() {
            Ok(page) if page < 0 => {
                issues.push(
                    json!({"field": "page", "message": "Too small: expected number to be >=0"}),
                );
            }
            Ok(_) => {}
            Err(_) => {
                issues.push(json!({"field": "page", "message": "Invalid input: expected number, received NaN"}));
            }
        }
    }

    if let Some(per_page_str) = query_value(query, "perPage") {
        match per_page_str.parse::<i64>() {
            Ok(per_page) if per_page < 1 => {
                issues.push(
                    json!({"field": "perPage", "message": "Too small: expected number to be >=1"}),
                );
            }
            Ok(per_page) if per_page > 100 => {
                issues.push(
                    json!({"field": "perPage", "message": "Too big: expected number to be <=100"}),
                );
            }
            Ok(_) => {}
            Err(_) => {
                issues.push(json!({"field": "perPage", "message": "Invalid input: expected number, received NaN"}));
            }
        }
    }

    if let Some(entity_type) = query_value(query, "entityType") {
        let valid_types = [
            "agent",
            "scorer",
            "rag_ingestion",
            "trajectory",
            "input_processor",
            "input_step_processor",
            "output_processor",
            "output_step_processor",
            "tool_result_processor",
            "workflow_step",
            "tool",
            "mcp_server",
            "workflow_run",
            "memory",
            "classifier",
        ];
        if !valid_types.contains(&entity_type) {
            issues.push(json!({
                "field": "entityType",
                "message": "Invalid option: expected one of \"agent\"|\"scorer\"|\"rag_ingestion\"|\"trajectory\"|\"input_processor\"|\"input_step_processor\"|\"output_processor\"|\"output_step_processor\"|\"tool_result_processor\"|\"workflow_step\"|\"tool\"|\"mcp_server\"|\"workflow_run\"|\"memory\"|\"classifier\""
            }));
        }
    }

    if issues.is_empty() {
        None
    } else {
        Some(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid query parameters", "issues": issues}),
            headers,
        ))
    }
}
