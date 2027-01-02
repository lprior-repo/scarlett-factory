use serde_json::{json, Value};

use super::{Step, post};

const TRACE: &str = "e2e-obs-trace";
const TIME: &str = "2026-02-10T00:00:00.000Z";
const WINDOW_FROM: &str = "2026-02-10T00:00:00.000Z";
const WINDOW_TO: &str = "2026-02-11T00:00:00.000Z";

fn window() -> Value {
    json!({"from": WINDOW_FROM, "to": WINDOW_TO})
}

pub fn steps() -> Vec<Step> {
    vec![
        post(
            "POST /api/observability/feedback",
            "/api/observability/feedback",
            json!({"feedback": {
                "traceId": TRACE,
                "feedbackType": "rating",
                "value": 1,
                "timestamp": TIME,
                "feedbackSource": "e2e",
                "comment": "flow feedback"
            }}),
        )
        .local()
        .has("/success", json!(true))
        .has("/data/traceId", json!(TRACE))
        .save("fb", "/data/feedbackId"),
        post(
            "PUT /api/observability/feedback/:feedbackId",
            "/api/observability/feedback/{fb}",
            json!({"feedback": {
                "feedbackId": "{fb}",
                "traceId": TRACE,
                "feedbackType": "rating",
                "value": 2,
                "timestamp": TIME,
                "feedbackSource": "e2e",
                "comment": "replaced"
            }}),
        )
        .local()
        .has("/success", json!(true)),
        post(
            "PATCH /api/observability/feedback/:feedbackId/review-status",
            "/api/observability/feedback/{fb}/review-status",
            json!({"reviewStatus": "reviewed"}),
        )
        .local()
        .has("/reviewStatus", json!("reviewed")),
        post(
            "POST /api/observability/feedback/aggregate",
            "/api/observability/feedback/aggregate",
            json!({"feedbackType": "rating", "aggregation": "sum", "timeRange": window()}),
        )
        .local(),
        post(
            "POST /api/observability/feedback/breakdown",
            "/api/observability/feedback/breakdown",
            json!({"feedbackType": "rating", "groupBy": ["feedbackType"], "aggregation": "sum", "timeRange": window()}),
        )
        .local(),
        post(
            "POST /api/observability/feedback/percentiles",
            "/api/observability/feedback/percentiles",
            json!({"feedbackType": "rating", "percentiles": [0.5], "interval": "1h"}),
        )
        .local(),
        post(
            "POST /api/observability/feedback/timeseries",
            "/api/observability/feedback/timeseries",
            json!({"feedbackType": "rating", "interval": "1h", "aggregation": "sum", "timeRange": window()}),
        )
        .local(),
        post(
            "POST /api/observability/metrics/aggregate",
            "/api/observability/metrics/aggregate",
            json!({"name": ["latency"], "aggregation": "sum", "timeRange": window()}),
        )
        .local(),
        post(
            "POST /api/observability/metrics/breakdown",
            "/api/observability/metrics/breakdown",
            json!({"name": ["latency"], "groupBy": ["name"], "aggregation": "sum", "timeRange": window()}),
        )
        .local(),
        post(
            "POST /api/observability/metrics/percentiles",
            "/api/observability/metrics/percentiles",
            json!({"name": "latency", "percentiles": [0.5], "interval": "1h"}),
        )
        .local(),
        post(
            "POST /api/observability/metrics/timeseries",
            "/api/observability/metrics/timeseries",
            json!({"name": ["latency"], "interval": "1h", "aggregation": "sum", "timeRange": window()}),
        )
        .local(),
        post(
            "POST /api/observability/scores",
            "/api/observability/scores",
            json!({"score": {
                "scorerId": "e2e-obs-scorer",
                "score": 0.75,
                "traceId": TRACE,
                "timestamp": TIME,
                "scoreSource": "e2e",
                "reason": "flow score"
            }}),
        )
        .local()
        .has("/success", json!(true))
        .has("/data/traceId", json!(TRACE))
        .save("score", "/data/scoreId"),
        post(
            "POST /api/observability/scores/aggregate",
            "/api/observability/scores/aggregate",
            json!({"scorerId": "e2e-obs-scorer", "aggregation": "sum", "timeRange": window()}),
        )
        .local(),
        post(
            "POST /api/observability/scores/breakdown",
            "/api/observability/scores/breakdown",
            json!({"scorerId": "e2e-obs-scorer", "groupBy": ["environment"], "aggregation": "sum", "timeRange": window()}),
        )
        .local(),
        post(
            "POST /api/observability/scores/percentiles",
            "/api/observability/scores/percentiles",
            json!({"scorerId": "e2e-obs-scorer", "percentiles": [0.5], "interval": "1h"}),
        )
        .local(),
        post(
            "POST /api/observability/scores/timeseries",
            "/api/observability/scores/timeseries",
            json!({"scorerId": "e2e-obs-scorer", "interval": "1h", "aggregation": "sum", "timeRange": window()}),
        )
        .local(),
        post(
            "POST /api/observability/spans/aggregate",
            "/api/observability/spans/aggregate",
            json!({"timeRange": window(), "interval": "1m", "groupBy": ["environment"], "measures": ["count"], "limit": 10}),
        )
        .local(),
        post(
            "POST /api/observability/spans/query",
            "/api/observability/spans/query",
            json!({"timeRange": window()}),
        )
        .local(),
        post(
            "POST /api/observability/threads/query",
            "/api/observability/threads/query",
            json!({"from": WINDOW_FROM, "to": WINDOW_TO, "page": {"limit": 10}}),
        )
        .local(),
        post(
            "POST /api/observability/traces/aggregate",
            "/api/observability/traces/aggregate",
            json!({"timeRange": window(), "interval": "1m", "limit": 10, "groupBy": ["environment"]}),
        )
        .local(),
        post(
            "POST /api/observability/traces/query",
            "/api/observability/traces/query",
            json!({"rootSource": "legacy", "timeRange": window()}),
        )
        .local(),
        post(
            "POST /api/observability/traces/query/fields",
            "/api/observability/traces/query/fields",
            json!({"timeRange": window(), "predicateScope": "trace"}),
        )
        .local(),
        post(
            "POST /api/observability/traces/query/values",
            "/api/observability/traces/query/values",
            json!({"timeRange": window(), "predicateScope": "trace", "path": "entityName"}),
        )
        .local(),
        post(
            "POST /api/observability/traces/score",
            "/api/observability/traces/score",
            json!({"scorerName": "e2e-obs-missing-scorer", "targets": [{"traceId": TRACE}]}),
        )
        .local()
        .status(&[404]).has("/error", json!("Scorer 'e2e-obs-missing-scorer' not found")),
        post(
            "POST /api/observability/traces/delete",
            "/api/observability/traces/delete",
            json!({"traceIds": [TRACE]}),
        )
        .local()
        .has("/success", json!(true)),
    ]
}
