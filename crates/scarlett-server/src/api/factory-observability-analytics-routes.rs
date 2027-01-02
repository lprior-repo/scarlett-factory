use axum::{
    http::{StatusCode, request::Parts},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::super::{
    native_json, native_raw_json,
    observability_analytics::AdmissionReply,
    observability_feedback_breakdown, observability_feedback_percentiles,
    observability_feedback_timeseries, observability_metric_breakdown,
    observability_metric_percentiles, observability_metric_timeseries,
    observability_numeric_aggregate::{AggregateError, Signal},
    observability_numeric_aggregate_query,
    observability_scope::ObservabilityScope,
    observability_score_aggregate, observability_score_breakdown, observability_score_percentiles,
    observability_score_timeseries,
};
use super::{admission_retry_after, aggregate_failure, timeseries_failure};

type Failure = fn(&axum::http::HeaderMap, AggregateError, &'static str) -> Response;
const LABEL_ZONE: &str = "UTC";

pub(super) fn is_route(path: &str) -> bool {
    path.strip_prefix("/api/observability/")
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(signal, operation)| {
            matches!(signal, "metrics" | "scores" | "feedback")
                && matches!(
                    operation,
                    "aggregate" | "breakdown" | "timeseries" | "percentiles"
                )
        })
}

pub(super) async fn dispatch(
    pool: &PgPool,
    path: &str,
    parts: &Parts,
    body: Option<Value>,
    scope: Option<&ObservabilityScope>,
) -> Response {
    let query = parts.uri.query();
    let headers = &parts.headers;
    match path.strip_prefix("/api/observability/").unwrap_or_default() {
        "metrics/aggregate" => {
            numeric_aggregate(pool, Signal::Metric, query, body, scope, headers).await
        }
        "feedback/aggregate" => {
            numeric_aggregate(pool, Signal::Feedback, query, body, scope, headers).await
        }
        "scores/aggregate" => admitted(
            observability_score_aggregate::handle(pool, query, body, scope)
                .await
                .map(encoded),
            headers,
            aggregate_failure,
            "Score aggregate failed",
        ),
        "scores/percentiles" => admitted(
            observability_score_percentiles::handle(pool, query, body, scope).await,
            headers,
            aggregate_failure,
            "Score percentiles failed",
        ),
        "metrics/percentiles" => admitted(
            observability_metric_percentiles::handle(pool, body, scope).await,
            headers,
            aggregate_failure,
            "Metric percentiles failed",
        ),
        "feedback/percentiles" => admitted(
            observability_feedback_percentiles::handle(pool, body, scope).await,
            headers,
            aggregate_failure,
            "Feedback percentiles failed",
        ),
        "scores/breakdown" => admitted(
            observability_score_breakdown::handle(pool, query, body, scope).await,
            headers,
            aggregate_failure,
            "Score breakdown failed",
        ),
        "feedback/breakdown" => admitted(
            observability_feedback_breakdown::handle(pool, body, scope).await,
            headers,
            aggregate_failure,
            "Feedback breakdown failed",
        ),
        "metrics/breakdown" => admitted(
            observability_metric_breakdown::handle(pool, body, scope, Some(LABEL_ZONE)).await,
            headers,
            timeseries_failure,
            "Metric breakdown failed",
        ),
        "scores/timeseries" => completed(
            observability_score_timeseries::handle(pool, query, body, scope, score_zone(parts))
                .await,
            headers,
            "Score time series failed",
        ),
        "feedback/timeseries" => completed(
            observability_feedback_timeseries::handle(
                pool,
                query,
                body,
                scope,
                feedback_zone(parts),
            )
            .await,
            headers,
            "Feedback time series failed",
        ),
        "metrics/timeseries" => completed(
            metric_timeseries(pool, parts, body, scope).await,
            headers,
            "Metric time series failed",
        ),
        _ => super::not_found(),
    }
}

async fn numeric_aggregate(
    pool: &PgPool,
    signal: Signal,
    query: Option<&str>,
    body: Option<Value>,
    scope: Option<&ObservabilityScope>,
    headers: &axum::http::HeaderMap,
) -> Response {
    match observability_numeric_aggregate_query::handle(pool, signal, body, query, scope).await {
        Ok(outcome) => reply(encoded(outcome), headers),
        Err(error) => {
            tracing::warn!(%error, kind = signal.kind(), "Numeric observability aggregate failed");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":error.public_message()}),
                headers,
            )
        }
    }
}

async fn metric_timeseries(
    pool: &PgPool,
    parts: &Parts,
    body: Option<Value>,
    scope: Option<&ObservabilityScope>,
) -> Result<(StatusCode, String), AggregateError> {
    let query = observability_metric_timeseries::handle(
        pool,
        parts.uri.query(),
        body,
        scope,
        Some(LABEL_ZONE),
    );
    #[cfg(test)]
    if parts
        .extensions
        .get::<super::MetricTimeSeriesDeadlineForTest>()
        .is_some()
    {
        return match tokio::time::timeout(std::time::Duration::ZERO, query).await {
            Ok(result) => result,
            Err(_) => Err(AggregateError::Deadline("timeseries")),
        };
    }
    query.await
}

fn encoded(outcome: AdmissionReply<(StatusCode, Value)>) -> AdmissionReply<(StatusCode, String)> {
    let encode = |(status, payload): (StatusCode, Value)| {
        let mut body = String::new();
        scarlett_core::contracts::js_json::write_js_value(&payload, &mut body);
        (status, body)
    };
    match outcome {
        AdmissionReply::Complete(response) => AdmissionReply::Complete(encode(response)),
        AdmissionReply::Busy(response) => AdmissionReply::Busy(encode(response)),
    }
}

fn reply(
    outcome: AdmissionReply<(StatusCode, impl Into<axum::body::Body>)>,
    headers: &axum::http::HeaderMap,
) -> Response {
    match outcome {
        AdmissionReply::Complete((status, body)) => native_raw_json(status, body, headers),
        AdmissionReply::Busy((status, body)) => {
            let mut response = native_raw_json(status, body, headers);
            admission_retry_after(&mut response);
            response
        }
    }
}

fn admitted(
    outcome: Result<AdmissionReply<(StatusCode, impl Into<axum::body::Body>)>, AggregateError>,
    headers: &axum::http::HeaderMap,
    failure: Failure,
    message: &'static str,
) -> Response {
    match outcome {
        Ok(outcome) => reply(outcome, headers),
        Err(error) => failure(headers, error, message),
    }
}

fn completed(
    outcome: Result<(StatusCode, String), AggregateError>,
    headers: &axum::http::HeaderMap,
    message: &'static str,
) -> Response {
    match outcome {
        Ok((status, body)) => native_raw_json(status, body, headers),
        Err(error) => timeseries_failure(headers, error, message),
    }
}

#[cfg(test)]
fn score_zone(parts: &Parts) -> Option<&'static str> {
    parts
        .extensions
        .get::<observability_score_timeseries::ScoreTimeSeriesZone>()
        .map(|zone| zone.0)
        .or(Some(LABEL_ZONE))
}

#[cfg(not(test))]
fn score_zone(_parts: &Parts) -> Option<&'static str> {
    Some(LABEL_ZONE)
}

#[cfg(test)]
fn feedback_zone(parts: &Parts) -> Option<&'static str> {
    parts
        .extensions
        .get::<observability_feedback_timeseries::FeedbackTimeSeriesZone>()
        .map(|zone| zone.0)
        .or(Some(LABEL_ZONE))
}

#[cfg(not(test))]
fn feedback_zone(_parts: &Parts) -> Option<&'static str> {
    Some(LABEL_ZONE)
}
