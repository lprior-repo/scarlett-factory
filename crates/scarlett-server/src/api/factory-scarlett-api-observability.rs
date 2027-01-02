use axum::{
    body::to_bytes,
    extract::{Request, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::borrow::Cow;

use super::{Original, native_json, observability_numeric_aggregate::Signal};

fn admission_retry_after(response: &mut Response) {
    response.headers_mut().insert(
        axum::http::header::RETRY_AFTER,
        axum::http::HeaderValue::from_static("1"),
    );
}

fn observability_json(
    status: StatusCode,
    body: Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    native_json(status, body, headers)
}

fn observability_response(
    status: StatusCode,
    body: String,
    headers: &axum::http::HeaderMap,
) -> Response {
    super::native_raw_json(status, body, headers)
}

#[path = "factory-observability-media.rs"]
pub(super) mod media;
#[path = "factory-observability-mutations.rs"]
mod mutations;

pub(super) const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
pub(super) const QUERY_BODY_LIMIT: usize = 262_144;

#[cfg(test)]
#[derive(Clone, Copy)]
pub(super) struct MetricTimeSeriesDeadlineForTest;

pub(super) async fn handle(
    State(_original): State<Original>,
    axum::Extension(storage): axum::Extension<super::ProjectReads>,
    request: Request,
) -> Response {
    let path = request.uri().path().to_owned();
    if let Some(mutation) = mutations::Mutation::route(request.method(), &path) {
        return mutation.execute(&storage.pool, request).await;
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
            return super::factory_scarlett_api_observability_span_query::spans_query(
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
                Ok(outcome) => {
                    let (busy, (status, payload)) = match outcome {
                        super::observability_analytics::AdmissionReply::Complete(response) => {
                            (false, response)
                        }
                        super::observability_analytics::AdmissionReply::Busy(response) => {
                            (true, response)
                        }
                    };
                    let mut body = String::new();
                    scarlett_core::contracts::js_json::write_js_value(&payload, &mut body);
                    let mut response = observability_response(status, body, &headers);
                    if busy {
                        admission_retry_after(&mut response);
                    }
                    response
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
                Ok(outcome) => {
                    let (busy, (status, payload)) = match outcome {
                        super::observability_analytics::AdmissionReply::Complete(response) => {
                            (false, response)
                        }
                        super::observability_analytics::AdmissionReply::Busy(response) => {
                            (true, response)
                        }
                    };
                    let mut body = String::new();
                    scarlett_core::contracts::js_json::write_js_value(&payload, &mut body);
                    let mut response = observability_response(status, body, &headers);
                    if busy {
                        admission_retry_after(&mut response);
                    }
                    response
                }
                Err(error) => aggregate_failure(&headers, error, "Score aggregate failed"),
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
                Ok(outcome) => {
                    let (busy, (status, body)) = match outcome {
                        super::observability_analytics::AdmissionReply::Complete(response) => {
                            (false, response)
                        }
                        super::observability_analytics::AdmissionReply::Busy(response) => {
                            (true, response)
                        }
                    };
                    let mut response = observability_response(status, body, &headers);
                    if busy {
                        admission_retry_after(&mut response);
                    }
                    response
                }
                Err(error) => aggregate_failure(&headers, error, "Score percentiles failed"),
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
                Ok(outcome) => {
                    let (busy, (status, body)) = match outcome {
                        super::observability_analytics::AdmissionReply::Complete(response) => {
                            (false, response)
                        }
                        super::observability_analytics::AdmissionReply::Busy(response) => {
                            (true, response)
                        }
                    };
                    let mut response = observability_response(status, body, &headers);
                    if busy {
                        admission_retry_after(&mut response);
                    }
                    response
                }
                Err(error) => aggregate_failure(&headers, error, "Metric percentiles failed"),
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
                Ok((status, body)) => observability_response(status, body, &headers),
                Err(error) => timeseries_failure(&headers, error, "Feedback time series failed"),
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
                Ok((status, body)) => observability_response(status, body, &headers),
                Err(error) => timeseries_failure(&headers, error, "Score time series failed"),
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
                Ok(Reply::Json(status, payload)) => observability_json(status, payload, &headers),
                Ok(Reply::AdmissionBusy(status, payload)) => {
                    let mut response = native_json(status, payload, &headers);
                    admission_retry_after(&mut response);
                    response
                }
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
                    // The reason quotes the request body; it goes to the caller only.
                    tracing::warn!("Trace discovery body rejected");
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
                Ok(outcome) => {
                    let (busy, (status, payload)) = match outcome {
                        super::observability_analytics::AdmissionReply::Complete(response) => {
                            (false, response)
                        }
                        super::observability_analytics::AdmissionReply::Busy(response) => {
                            (true, response)
                        }
                    };
                    let mut response = observability_json(status, payload, &headers);
                    if busy {
                        admission_retry_after(&mut response);
                    }
                    response
                }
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
                Ok(outcome) => {
                    let (busy, (status, payload)) = match outcome {
                        super::observability_analytics::AdmissionReply::Complete(response) => {
                            (false, response)
                        }
                        super::observability_analytics::AdmissionReply::Busy(response) => {
                            (true, response)
                        }
                    };
                    let mut response = super::native_raw_json(status, payload, &headers);
                    if busy {
                        admission_retry_after(&mut response);
                    }
                    response
                }
                Err(error) => aggregate_failure(&headers, error, "Score breakdown failed"),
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
                Ok(outcome) => {
                    let (busy, (status, payload)) = match outcome {
                        super::observability_analytics::AdmissionReply::Complete(response) => {
                            (false, response)
                        }
                        super::observability_analytics::AdmissionReply::Busy(response) => {
                            (true, response)
                        }
                    };
                    let mut response = super::native_raw_json(status, payload, &headers);
                    if busy {
                        admission_retry_after(&mut response);
                    }
                    response
                }
                Err(error) => aggregate_failure(&headers, error, "Feedback breakdown failed"),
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
                Ok(outcome) => {
                    let (busy, (status, body)) = match outcome {
                        super::observability_analytics::AdmissionReply::Complete(response) => {
                            (false, response)
                        }
                        super::observability_analytics::AdmissionReply::Busy(response) => {
                            (true, response)
                        }
                    };
                    let mut response = observability_response(status, body, &headers);
                    if busy {
                        admission_retry_after(&mut response);
                    }
                    response
                }
                Err(error) => aggregate_failure(&headers, error, "Feedback percentiles failed"),
            };
        }
        if path == "/api/observability/metrics/breakdown" {
            let parsed = match media::parse(&headers, body).await {
                Ok(parsed) => parsed,
                Err(error) => return media::bad_request(&headers, error),
            };
            let zone = std::env::var_os("TZ");
            let zone = zone.as_ref().map(|zone| zone.to_str().unwrap_or(""));
            return match super::observability_metric_breakdown::handle(
                &storage.pool,
                parsed,
                local,
                zone,
            )
            .await
            {
                Ok(outcome) => {
                    let (busy, (status, payload)) = match outcome {
                        super::observability_analytics::AdmissionReply::Complete(response) => {
                            (false, response)
                        }
                        super::observability_analytics::AdmissionReply::Busy(response) => {
                            (true, response)
                        }
                    };
                    let mut response = super::native_raw_json(status, payload, &headers);
                    if busy {
                        admission_retry_after(&mut response);
                    }
                    response
                }
                Err(error) => timeseries_failure(&headers, error, "Metric breakdown failed"),
            };
        }
        if path == "/api/observability/metrics/timeseries" {
            let parsed = match media::parse(&headers, body).await {
                Ok(parsed) => parsed,
                Err(error) => return media::bad_request(&headers, error),
            };
            let zone = std::env::var_os("TZ");
            let zone = zone.as_ref().map(|zone| zone.to_str().unwrap_or(""));
            let outcome = {
                let query = super::observability_metric_timeseries::handle(
                    &storage.pool,
                    parts.uri.query(),
                    parsed,
                    local,
                    zone,
                );
                #[cfg(test)]
                if parts
                    .extensions
                    .get::<MetricTimeSeriesDeadlineForTest>()
                    .is_some()
                {
                    match tokio::time::timeout(std::time::Duration::ZERO, query).await {
                        Ok(result) => result,
                        Err(_) => Err(
                            super::observability_numeric_aggregate::AggregateError::Deadline(
                                "timeseries",
                            ),
                        ),
                    }
                } else {
                    query.await
                }
                #[cfg(not(test))]
                {
                    query.await
                }
            };
            return match outcome {
                Ok((status, body)) => observability_response(status, body, &headers),
                Err(error) => timeseries_failure(&headers, error, "Metric time series failed"),
            };
        }
        let parsed = match media::parse(&headers, body).await {
            Ok(parsed) => parsed,
            Err(error) => return media::bad_request(&headers, error),
        };
        let (outcome, failure) = match path.as_str() {
            "/api/observability/threads/query" => (
                super::observability_thread_query::handle(&storage.pool, parsed, local).await,
                "Thread query failed",
            ),
            "/api/observability/spans/aggregate" => (
                super::observability_span_aggregate::handle(&storage.pool, parsed, local).await,
                "Span aggregate failed",
            ),
            _ => return not_found(),
        };
        return match outcome {
            Ok(outcome) => {
                let (busy, (status, payload)) = match outcome {
                    super::observability_analytics::AdmissionReply::Complete(response) => {
                        (false, response)
                    }
                    super::observability_analytics::AdmissionReply::Busy(response) => {
                        (true, response)
                    }
                };
                let mut response = observability_json(status, payload, &headers);
                if busy {
                    admission_retry_after(&mut response);
                }
                response
            }
            Err(error) => {
                tracing::warn!(%error, "{failure}");
                native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":failure}),
                    &headers,
                )
            }
        };
    }
    let local = local_enabled(&request);
    if request.method() == Method::PATCH
        && let Some(id) = feedback_review_id(&path)
    {
        return update_feedback_review(&storage.pool, request, id, local).await;
    }
    let headers = request.headers();
    if let Some((trace, score_id)) = trace_score_path(&path) {
        if !matches!(*request.method(), Method::GET | Method::HEAD) {
            return not_found();
        }
        if !local {
            return observability_unavailable(request.uri().query(), headers);
        }
        return super::factory_scarlett_api_scores::get_trace_score(
            &storage.pool,
            request,
            trace,
            score_id,
        )
        .await;
    }
    if let Some(trace) = trace_scores_path(&path) {
        if !matches!(*request.method(), Method::GET | Method::HEAD) {
            return not_found();
        }
        if !local {
            return observability_unavailable(request.uri().query(), headers);
        }
        return super::factory_scarlett_api_scores::list_trace(&storage.pool, request, trace).await;
    }
    if let Some((trace, span)) = score_path(&path) {
        if !matches!(*request.method(), Method::GET | Method::HEAD) {
            return not_found();
        }
        if !local {
            return observability_unavailable(request.uri().query(), headers);
        }
        return super::factory_scarlett_api_scores::list_span(&storage.pool, request, trace, span)
            .await;
    }
    if path == "/api/observability/capabilities" {
        let mut info = capabilities();
        if local {
            info["observabilityStorageType"] = json!("pg");
            let flags = &mut info["capabilities"];
            flags["logs"] = json!(true);
            flags["feedback"] = json!(true);
            flags["feedbackReplacement"] = json!(true);
            flags["threadQuery"] = json!(true);
            flags["threadQueryRows"] = json!(true);
            flags["spanAggregate"] = json!(true);
            flags["deltaPolling"] = json!(true);
            flags["traceAggregate"] = json!(true);
            flags["aggregateTimeToFirstMeasures"] = json!(true);
            flags["traceQueryDiscovery"] = json!(true);
            flags["traceQuery"] = json!(true);
            flags["spanQuery"] = json!(true);
            flags["spanQueryContextFields"] = json!(true);
            flags["spanQueryDurationSort"] = json!(true);
            flags["spanQueryModelFields"] = json!(true);
            flags["spanQueryModelProviderSort"] = json!(true);
            flags["spanQueryOutcomeFields"] = json!(true);
            flags["spanAggregateModelDimensions"] = json!(true);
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
            Ok(outcome) => {
                let (busy, (status, body)) = match outcome {
                    super::observability_analytics::AdmissionReply::Complete(response) => {
                        (false, response)
                    }
                    super::observability_analytics::AdmissionReply::Busy(response) => {
                        (true, response)
                    }
                };
                let mut response = observability_json(status, body, headers);
                if busy {
                    admission_retry_after(&mut response);
                }
                response
            }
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
            let branches_delta = delta && path == "/api/observability/branches";
            if !trace_delta && !signal_delta && !branches_delta {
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
            } else if branches_delta {
                super::observability_traces::branch_delta::read(pool, query).await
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
pub(super) fn local_enabled(_request: &Request) -> bool {
    let local = super::observability_store::enabled();
    #[cfg(test)]
    let local = local
        || _request
            .extensions()
            .get::<super::observability_store::LocalObservabilityForTest>()
            .is_some();
    local
}

fn aggregate_failure(
    headers: &axum::http::HeaderMap,
    error: super::observability_numeric_aggregate::AggregateError,
    failure: &'static str,
) -> Response {
    use super::observability_numeric_aggregate::AggregateError;

    tracing::warn!(%error, "{failure}");
    let message = match error {
        AggregateError::Database { .. } | AggregateError::Deadline(_) => failure.to_owned(),
        error => error.public_message(),
    };
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": message}),
        headers,
    )
}

fn timeseries_failure(
    headers: &axum::http::HeaderMap,
    error: super::observability_numeric_aggregate::AggregateError,
    failure: &'static str,
) -> Response {
    use super::observability_numeric_aggregate::AggregateError;

    tracing::warn!(%error, "{failure}");
    let busy = matches!(error, AggregateError::AdmissionBusy(_));
    let (status, message) = match error {
        AggregateError::AdmissionBusy(_) => {
            (StatusCode::SERVICE_UNAVAILABLE, error.public_message())
        }
        AggregateError::Database { .. } => (StatusCode::INTERNAL_SERVER_ERROR, failure.to_owned()),
        AggregateError::Readiness(_) => (StatusCode::SERVICE_UNAVAILABLE, error.public_message()),
        AggregateError::Deadline(_) => (StatusCode::SERVICE_UNAVAILABLE, failure.to_owned()),
        error => (StatusCode::INTERNAL_SERVER_ERROR, error.public_message()),
    };
    let mut response = native_json(status, json!({"error": message}), headers);
    if busy {
        admission_retry_after(&mut response);
    }
    response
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
        Ok(Reply::Json(status, body)) => observability_json(status, body, headers),
        Ok(Reply::AdmissionBusy(status, body)) => {
            let mut response = native_json(status, body, headers);
            admission_retry_after(&mut response);
            response
        }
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
            | [_, "scores"]
            | [_, "scores", _]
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

fn trace_score_path(path: &str) -> Option<(&str, &str)> {
    let parts: Vec<_> = path.trim_matches('/').split('/').collect();
    matches!(
        parts.as_slice(),
        ["api", "observability", "traces", _, "scores", _]
    )
    .then(|| (parts[3], parts[5]))
}

fn trace_scores_path(path: &str) -> Option<&str> {
    let parts: Vec<_> = path.trim_matches('/').split('/').collect();
    matches!(
        parts.as_slice(),
        ["api", "observability", "traces", _, "scores"]
    )
    .then(|| parts[3])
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
    query_value(Some(query), "mode").is_some_and(|mode| mode == "delta")
}

fn query_has(query: Option<&str>, key: &str) -> bool {
    query_value(query, key).is_some()
}

fn query_has_value(query: Option<&str>, key: &str, expected: &str) -> bool {
    query_value(query, key).is_some_and(|value| value == expected)
}

fn query_value<'a>(query: Option<&'a str>, key: &str) -> Option<Cow<'a, str>> {
    form_urlencoded::parse(query?.as_bytes())
        .filter(|(name, _)| name == key)
        .map(|(_, value)| value)
        .last()
}

#[cfg(test)]
mod query_validation_tests {
    use super::{
        StatusCode, is_delta_query, query_has, query_value, validate_pagination_and_filters,
    };

    #[test]
    fn delta_refinements_and_orderby_enums() {
        let headers = axum::http::HeaderMap::new();
        let r = validate_pagination_and_filters(Some("mode=delta&page=1"), &headers)
            .expect("delta page");
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
        let r = validate_pagination_and_filters(Some("after=x"), &headers)
            .expect("after without delta");
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
        let r = validate_pagination_and_filters(Some("field=endedAt&direction=ASC"), &headers);
        assert!(r.is_none());
        let r =
            validate_pagination_and_filters(Some("field=traceId"), &headers).expect("bad field");
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
        let r = validate_pagination_and_filters(Some("direction=asc"), &headers)
            .expect("bad direction");
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    }
    #[test]
    fn mode_must_be_a_supported_value_for_every_occurrence() {
        let headers = axum::http::HeaderMap::new();
        assert!(validate_pagination_and_filters(Some("mode=page"), &headers).is_none());
        assert!(validate_pagination_and_filters(Some("mode=delta"), &headers).is_none());
        for query in [
            "mode=unknown",
            "mode=page&mode=unknown",
            "mode=unknown&mode=delta",
            "mode=delta&mode=unknown",
        ] {
            let response = validate_pagination_and_filters(Some(query), &headers)
                .expect("an unknown mode occurrence must be rejected");
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{query}");
        }
    }

    #[test]
    fn decoded_last_occurrence_drives_validation_and_delta_dispatch() {
        let headers = axum::http::HeaderMap::new();
        for query in ["mode=page&mode=delta", "mode=%64elta"] {
            assert!(is_delta_query(query), "{query}");
            assert!(validate_pagination_and_filters(Some(query), &headers).is_none());
        }
        for query in ["mode=delta&mode=page", "mode=%70age"] {
            assert!(!is_delta_query(query), "{query}");
            assert!(validate_pagination_and_filters(Some(query), &headers).is_none());
        }
        assert!(is_delta_query("mode=page&mode=delta&mode=page&mode=delta"));
        assert!(!is_delta_query("mode=delta&mode=page&mode=delta&mode=page"));
        assert!(
            validate_pagination_and_filters(Some("mode=delta&mode=page&after=x"), &headers)
                .is_some()
        );
        assert!(
            validate_pagination_and_filters(Some("mode=page&mode=delta&page=1"), &headers)
                .is_some()
        );
    }

    #[test]
    fn decoded_last_occurrence_applies_to_every_validated_key() {
        let headers = axum::http::HeaderMap::new();
        for query in [
            "page=-1&page=0",
            "page=%30",
            "perPage=0&perPage=10",
            "perPage=101&perPage=10",
            "entityType=bogus&entityType=agent",
            "field=traceId&field=endedAt",
            "direction=asc&direction=ASC",
        ] {
            assert!(
                validate_pagination_and_filters(Some(query), &headers).is_none(),
                "{query}"
            );
        }
        for query in [
            "page=0&page=-1",
            "perPage=10&perPage=0",
            "perPage=10&perPage=101",
            "entityType=agent&entityType=bogus",
            "field=endedAt&field=traceId",
            "direction=ASC&direction=asc",
        ] {
            let response = validate_pagination_and_filters(Some(query), &headers)
                .expect("the last occurrence must be validated");
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{query}");
        }
        assert_eq!(
            query_value(Some("page=%31&page=%32"), "page").as_deref(),
            Some("2")
        );
        assert_eq!(
            query_value(Some("unrelated=x&page=first&page=last"), "page").as_deref(),
            Some("last")
        );
    }

    #[test]
    fn bare_and_empty_keys_are_present_but_not_delta() {
        let headers = axum::http::HeaderMap::new();
        for query in ["mode", "mode=", "mode&mode=delta&mode"] {
            assert!(!is_delta_query(query), "{query}");
            assert!(query_has(Some(query), "mode"), "{query}");
            let response = validate_pagination_and_filters(Some(query), &headers)
                .expect("an empty mode is unsupported");
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{query}");
        }
        assert!(query_has(Some("limit"), "limit"));
        assert!(query_has(Some("limit="), "limit"));
        assert!(!query_has(Some("unrelated=1"), "limit"));
        assert!(validate_pagination_and_filters(Some("limit"), &headers).is_some());
        assert!(validate_pagination_and_filters(Some("limit&mode=delta"), &headers).is_none());
        assert!(
            validate_pagination_and_filters(Some("mode=delta&mode=page&limit"), &headers).is_some()
        );
    }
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

    let invalid_mode = query
        .into_iter()
        .flat_map(|query| form_urlencoded::parse(query.as_bytes()))
        .any(|(name, mode)| name == "mode" && !matches!(mode.as_ref(), "page" | "delta"));
    if invalid_mode {
        issues.push(json!({
            "field": "mode",
            "message": "Invalid option: expected one of \"page\"|\"delta\""
        }));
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
        if !valid_types.contains(&entity_type.as_ref()) {
            issues.push(json!({
                "field": "entityType",
                "message": "Invalid option: expected one of \"agent\"|\"scorer\"|\"rag_ingestion\"|\"trajectory\"|\"input_processor\"|\"input_step_processor\"|\"output_processor\"|\"output_step_processor\"|\"tool_result_processor\"|\"workflow_step\"|\"tool\"|\"mcp_server\"|\"workflow_run\"|\"memory\"|\"classifier\""
            }));
        }
    }

    let delta_mode = query_value(query, "mode").is_some_and(|mode| mode == "delta");
    if delta_mode {
        for (field, message) in [
            ("page", "`page` is not allowed when `mode=delta`"),
            ("perPage", "`perPage` is not allowed when `mode=delta`"),
            ("field", "`field` is not allowed when `mode=delta`"),
            ("direction", "`direction` is not allowed when `mode=delta`"),
        ] {
            if query_has(query, field) {
                issues.push(json!({"field": field, "message": message}));
            }
        }
    } else {
        if query_has(query, "after") {
            issues.push(
                json!({"field": "after", "message": "`after` is only allowed when `mode=delta`"}),
            );
        }
        if query_has(query, "limit") {
            issues.push(
                json!({"field": "limit", "message": "`limit` is only allowed when `mode=delta`"}),
            );
        }
    }
    if let Some(field) = query_value(query, "field") {
        if !matches!(field.as_ref(), "startedAt" | "endedAt") {
            issues.push(json!({"field": "field", "message": "Invalid option: expected one of \"startedAt\" | \"endedAt\""}));
        }
    }
    if let Some(direction) = query_value(query, "direction") {
        if !matches!(direction.as_ref(), "ASC" | "DESC") {
            issues.push(json!({"field": "direction", "message": "Invalid option: expected one of \"ASC\" | \"DESC\""}));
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
