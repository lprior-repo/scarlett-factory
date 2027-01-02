use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::time::timeout;
use tower::ServiceExt as _;

use super::{Scope, canonical_fields, path_suggests, validate_discovery};
use crate::units::observability_store::FIXTURE_PROJECT;

const FIELDS: &str = "/api/observability/traces/query/fields";
const VALUES: &str = "/api/observability/traces/query/values";
const FROM: &str = "2026-01-01T00:00:00Z";
const TO: &str = "2026-01-02T00:00:00Z";
const ROOT_TIME: &str = "2026-01-01T10:00:00";

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn body_json(scope: &str) -> Value {
    json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": scope})
}

async fn post(
    router: &Router,
    path: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri(path)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let response: Response = timeout(
        std::time::Duration::from_secs(40),
        router.clone().oneshot(request),
    )
    .await??;
    let status = response.status();
    let bytes = timeout(
        std::time::Duration::from_secs(5),
        to_bytes(response.into_body(), 64 * 1024),
    )
    .await??;
    Ok((status, serde_json::from_slice(&bytes)?))
}

async fn seed_root(
    pool: &PgPool,
    trace_id: &str,
    span_id: &str,
    name: &str,
    entity_name: &str,
    outcome: &str,
    metadata: Value,
    tags: Value,
    started: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt",
              "parentSpanId","entityName","entityType","outcome","environment","metadata","tags",project_id)
           VALUES ($1,$2,$3,'agent_run',false,$8::text::timestamp,$8::text::timestamp,$8::text::timestamp,
              NULL,$4,'agent',$5,'prod',$6,$7,$9)"#,
    )
    .bind(trace_id)
    .bind(span_id)
    .bind(name)
    .bind(entity_name)
    .bind(outcome)
    .bind(metadata)
    .bind(tags)
    .bind(started)
    .bind(FIXTURE_PROJECT)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_child(
    pool: &PgPool,
    trace_id: &str,
    span_id: &str,
    name: &str,
    parent: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId",project_id)
           VALUES ($1,$2,$3,'tool_call',false,$4::text::timestamp,$4::text::timestamp,$4::timestamp,$5,$6)"#,
    )
    .bind(trace_id)
    .bind(span_id)
    .bind(name)
    .bind(ROOT_TIME)
    .bind(parent)
    .bind(FIXTURE_PROJECT)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_event(
    pool: &PgPool,
    kind: &str,
    id: &str,
    _trace_id: &str,
    payload: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO scarlett_observability_events (kind,id,timestamp,payload,project_id) VALUES ($1,$2,$3::text::timestamptz,$4,$5)",
    )
    .bind(kind)
    .bind(id)
    .bind(ROOT_TIME)
    .bind(payload)
    .bind(FIXTURE_PROJECT)
    .execute(pool)
    .await?;
    Ok(())
}

async fn fx() -> Result<
    (
        super::super::observability_traces::delta_tests::Fixture,
        Router,
    ),
    Box<dyn std::error::Error>,
> {
    let fixture = super::super::observability_traces::delta_tests::fixture().await?;
    let router = super::super::observability_traces::delta_tests::router_for(&fixture).await?;
    Ok((fixture, router))
}

#[tokio::test]
async fn fields_trace_scope_returns_canonical_observed_and_aggregate() -> TestResult {
    let (fixture, router) = fx().await?;
    let pool = fixture.pool;
    for index in 0..3 {
        seed_root(
            &pool,
            &format!("trace-{index}"),
            &format!("root-{index}"),
            "Delta fixture",
            &format!("Entity-{index}"),
            if index == 0 { "error" } else { "success" },
            json!({"env": "prod", "region": "eu", "num": index, "blank": ""}),
            json!([format!("tag-{index}")]),
            ROOT_TIME,
        )
        .await?;
    }
    let (status, payload) = post(&router, FIELDS, body_json("trace")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        payload["canonicalFields"].as_array().map(Vec::len),
        Some(25)
    );
    let observed = payload["observedFields"]
        .as_array()
        .ok_or("observedFields missing")?;
    let env = observed
        .iter()
        .find(|field| field["path"] == json!("metadata.env"))
        .ok_or("metadata.env missing")?;
    assert_eq!(env["occurrences"], json!(3));
    assert_eq!(env["valueKind"], json!("string"));
    assert_eq!(env["valueSuggestions"], json!(true));
    let region = observed
        .iter()
        .find(|field| field["path"] == json!("metadata.region"))
        .ok_or("metadata.region missing")?;
    assert_eq!(region["occurrences"], json!(3));
    assert!(
        observed
            .iter()
            .all(|field| field["path"] != json!("metadata.num"))
    );
    assert!(
        observed
            .iter()
            .all(|field| field["path"] != json!("metadata.blank"))
    );
    assert_eq!(payload["observedFieldsTruncated"], json!(false));
    let aggregate = payload["aggregate"]
        .as_object()
        .ok_or("aggregate missing")?;
    assert_eq!(aggregate["dimensions"].as_array().map(Vec::len), Some(17));
    assert_eq!(aggregate["measures"].as_array().map(Vec::len), Some(38));
    assert_eq!(aggregate["measures"][0]["name"], json!("count"));
    assert!(
        aggregate["measures"]
            .as_array()
            .ok_or("measures")?
            .iter()
            .any(|measure| measure["name"] == json!("timeToFirstToken.avg"))
    );
    Ok(())
}

#[tokio::test]
async fn fields_ignore_metadata_values_without_trimmed_suggestions() -> TestResult {
    let (fixture, router) = fx().await?;
    let pool = fixture.pool;
    seed_root(
        &pool,
        "trace-whitespace",
        "root-whitespace",
        "Whitespace fixture",
        "Entity",
        "success",
        json!({"blank": "\t\u{00a0}\u{feff}", "visible": "ok"}),
        json!([]),
        ROOT_TIME,
    )
    .await?;
    let (status, payload) = post(&router, FIELDS, body_json("trace")).await?;
    assert_eq!(status, StatusCode::OK);
    let observed = payload["observedFields"]
        .as_array()
        .ok_or("observed missing")?;
    assert!(
        observed
            .iter()
            .all(|field| field["path"] != json!("metadata.blank"))
    );
    assert!(
        observed
            .iter()
            .any(|field| field["path"] == json!("metadata.visible"))
    );

    let (status, payload) = post(
        &router,
        VALUES,
        json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": "trace", "path": "metadata.blank"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload, json!({"values": [], "valuesTruncated": false}));
    Ok(())
}

#[tokio::test]
async fn fields_search_filters_canonical_and_observed() -> TestResult {
    let (fixture, router) = fx().await?;
    let pool = fixture.pool;
    seed_root(
        &pool,
        "trace-search",
        "root-search",
        "Delta fixture",
        "Entity",
        "success",
        json!({"env": "prod", "region": "eu"}),
        json!([]),
        ROOT_TIME,
    )
    .await?;
    let (status, payload) = post(
        &router,
        FIELDS,
        json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": "trace", "search": "env"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let observed = payload["observedFields"]
        .as_array()
        .ok_or("observed missing")?;
    assert_eq!(observed.len(), 1);
    assert_eq!(observed[0]["path"], json!("metadata.env"));
    let canonical = payload["canonicalFields"]
        .as_array()
        .ok_or("canonical missing")?;
    assert_eq!(canonical.len(), 1);
    assert_eq!(canonical[0]["path"], json!("environment"));
    Ok(())
}

#[tokio::test]
async fn fields_limit_truncates_observed() -> TestResult {
    let (fixture, router) = fx().await?;
    let pool = fixture.pool;
    for index in 0..3 {
        seed_root(
            &pool,
            &format!("trace-lim-{index}"),
            &format!("root-lim-{index}"),
            "Delta fixture",
            "Entity",
            "success",
            json!({"alpha": "v", "beta": "v", "gamma": "v"}),
            json!([]),
            ROOT_TIME,
        )
        .await?;
    }
    let (status, payload) = post(
        &router,
        FIELDS,
        json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": "trace", "limit": 2}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let observed = payload["observedFields"]
        .as_array()
        .ok_or("observed missing")?;
    assert_eq!(observed.len(), 2);
    assert_eq!(payload["observedFieldsTruncated"], json!(true));
    assert_eq!(observed[0]["path"], json!("metadata.alpha"));
    assert_eq!(observed[1]["path"], json!("metadata.beta"));
    Ok(())
}

#[tokio::test]
async fn fields_non_trace_scope_has_empty_observed_and_no_aggregate() -> TestResult {
    let (fixture, router) = fx().await?;
    let pool = fixture.pool;
    seed_root(
        &pool,
        "trace-scope",
        "root-scope",
        "Delta fixture",
        "Entity",
        "success",
        json!({"env": "prod"}),
        json!([]),
        ROOT_TIME,
    )
    .await?;
    for scope in ["spans", "scores", "feedback"] {
        let (status, payload) = post(&router, FIELDS, body_json(scope)).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["observedFields"], json!([]));
        assert_eq!(payload["observedFieldsTruncated"], json!(false));
        assert!(payload.get("aggregate").is_none());
    }
    let canonical_spans = canonical_fields(Scope::Spans, None);
    assert_eq!(canonical_spans.len(), 26);
    let canonical_feedback = canonical_fields(Scope::Feedback, None);
    assert_eq!(canonical_feedback.len(), 10);
    Ok(())
}

#[tokio::test]
async fn values_trace_entity_name_counts_and_window() -> TestResult {
    let (fixture, router) = fx().await?;
    let pool = fixture.pool;
    seed_root(
        &pool,
        "trace-v1",
        "root-v1",
        "Delta fixture",
        "Alpha",
        "success",
        json!({}),
        json!([]),
        ROOT_TIME,
    )
    .await?;
    seed_root(
        &pool,
        "trace-v2",
        "root-v2",
        "Delta fixture",
        "Alpha",
        "success",
        json!({}),
        json!([]),
        ROOT_TIME,
    )
    .await?;
    seed_root(
        &pool,
        "trace-v3",
        "root-v3",
        "Delta fixture",
        "Beta",
        "success",
        json!({}),
        json!([]),
        ROOT_TIME,
    )
    .await?;
    seed_root(
        &pool,
        "trace-old",
        "root-old",
        "Delta fixture",
        "Old",
        "success",
        json!({}),
        json!([]),
        "2025-12-31T10:00:00",
    )
    .await?;
    let (status, payload) = post(&router, VALUES, json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": "trace", "path": "entityName"})).await?;
    assert_eq!(status, StatusCode::OK);
    let values = payload["values"].as_array().ok_or("values missing")?;
    assert_eq!(values.len(), 2);
    assert_eq!(values[0]["value"], json!("Alpha"));
    assert_eq!(values[0]["count"], json!(2));
    assert_eq!(values[1]["value"], json!("Beta"));
    assert_eq!(values[1]["count"], json!(1));
    assert_eq!(payload["valuesTruncated"], json!(false));
    Ok(())
}

#[tokio::test]
async fn values_trace_tags_distinct() -> TestResult {
    let (fixture, router) = fx().await?;
    let pool = fixture.pool;
    seed_root(
        &pool,
        "trace-tags",
        "root-tags",
        "Delta fixture",
        "Entity",
        "success",
        json!({}),
        json!(["alpha", "beta", "\talpha\u{feff}", "\u{a0}", 42]),
        ROOT_TIME,
    )
    .await?;
    seed_root(
        &pool,
        "trace-tags-second",
        "root-tags-second",
        "Second fixture",
        "Entity",
        "success",
        json!({}),
        json!(["alpha"]),
        ROOT_TIME,
    )
    .await?;
    let (status, payload) = post(
        &router,
        VALUES,
        json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": "trace", "path": "tags"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let values = payload["values"].as_array().ok_or("values missing")?;
    assert_eq!(values.len(), 2);
    assert_eq!(values[0]["value"], json!("alpha"));
    assert_eq!(values[0]["count"], json!(2));
    assert_eq!(values[1]["value"], json!("beta"));
    Ok(())
}

#[tokio::test]
async fn values_trace_metadata_and_search_limit() -> TestResult {
    let (fixture, router) = fx().await?;
    let pool = fixture.pool;
    for index in 0..3 {
        let region = ["eu", "\teu\u{a0}", "us"][index];
        seed_root(
            &pool,
            &format!("trace-meta-{index}"),
            &format!("root-meta-{index}"),
            "Delta fixture",
            "Entity",
            "success",
            json!({"region": region}),
            json!([]),
            ROOT_TIME,
        )
        .await?;
    }
    let (status, payload) = post(&router, VALUES, json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": "trace", "path": "metadata.region"})).await?;
    assert_eq!(status, StatusCode::OK);
    let values = payload["values"].as_array().ok_or("values missing")?;
    assert_eq!(values.len(), 2);
    assert_eq!(values[0]["value"], json!("eu"));
    assert_eq!(values[0]["count"], json!(2));
    let (status, payload) = post(&router, VALUES, json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": "trace", "path": "metadata.region", "search": "eu", "limit": 1})).await?;
    assert_eq!(status, StatusCode::OK);
    let values = payload["values"].as_array().ok_or("values missing")?;
    assert_eq!(values.len(), 1);
    assert_eq!(values[0]["value"], json!("eu"));
    assert_eq!(payload["valuesTruncated"], json!(false));
    let (status, payload) = post(&router, VALUES, json!({"timeRange":{"from":FROM,"to":TO},"predicateScope":"trace","path":"metadata.region","limit":1})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        payload,
        json!({"values":[{"value":"eu","count":2}],"valuesTruncated":true})
    );
    Ok(())
}

#[tokio::test]
async fn values_spans_and_scores_and_feedback_scopes() -> TestResult {
    let (fixture, router) = fx().await?;
    let pool = fixture.pool;
    seed_root(
        &pool,
        "trace-multi",
        "root-multi",
        "Delta fixture",
        "Entity",
        "success",
        json!({}),
        json!([]),
        ROOT_TIME,
    )
    .await?;
    seed_child(&pool, "trace-multi", "child-1", "Tool call", "root-multi").await?;
    seed_child(&pool, "trace-multi", "child-2", "Tool call", "root-multi").await?;
    seed_child(&pool, "trace-multi", "child-3", "Web fetch", "root-multi").await?;
    sqlx::query(r#"UPDATE public.scarlett_ai_spans SET attributes = '{"model":"legacy-model","provider":"legacy-provider"}'::jsonb WHERE "traceId" = 'trace-multi' AND "spanId" = 'child-1'"#).execute(&pool).await?;
    sqlx::query(r#"UPDATE public.scarlett_ai_spans SET model = 'typed-model', provider = 'typed-provider', attributes = '{"model":"shadow-model","provider":"shadow-provider"}'::jsonb WHERE "traceId" = 'trace-multi' AND "spanId" = 'child-2'"#).execute(&pool).await?;
    sqlx::query(r#"UPDATE public.scarlett_ai_spans SET attributes = '{"model":42,"provider":false}'::jsonb WHERE "traceId" = 'trace-multi' AND "spanId" = 'child-3'"#).execute(&pool).await?;
    for (path, older_data, typed) in [
        ("model", "legacy-model", "typed-model"),
        ("provider", "legacy-provider", "typed-provider"),
    ] {
        let (status, payload) = post(
            &router,
            VALUES,
            json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": "spans", "path": path}),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            payload,
            json!({"values":[{"value":older_data,"count":1},{"value":typed,"count":1}],"valuesTruncated":false})
        );
    }
    let (status, payload) = post(&router, VALUES, json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": "spans", "path": "metadata.model"})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(payload["issues"][0]["path"], json!(["path"]));
    seed_event(&pool, "score", "score-1", "trace-multi", json!({"traceId": "trace-multi", "scorerId": "hallucination", "scoreSource": "auto", "score": 0.1})).await?;
    seed_event(&pool, "score", "score-2", "trace-multi", json!({"traceId": "trace-multi", "scorerId": "hallucination", "scoreSource": "auto", "score": 0.2})).await?;
    seed_event(&pool, "score", "score-3", "trace-multi", json!({"traceId": "trace-multi", "scorerId": "relevance", "scoreSource": "manual", "score": 0.8})).await?;
    seed_event(
        &pool,
        "feedback",
        "feedback-1",
        "trace-multi",
        json!({"traceId": "trace-multi", "feedbackType": "like", "feedbackSource": "ui"}),
    )
    .await?;
    seed_event(
        &pool,
        "feedback",
        "feedback-2",
        "trace-multi",
        json!({"traceId": "trace-multi", "feedbackType": "like", "source": "ui"}),
    )
    .await?;
    let (status, payload) = post(
        &router,
        VALUES,
        json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": "spans", "path": "name"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let values = payload["values"].as_array().ok_or("spans values missing")?;
    assert_eq!(values.len(), 3);
    assert_eq!(values[0]["value"], json!("Tool call"));
    assert_eq!(values[0]["count"], json!(2));
    assert_eq!(values[1]["value"], json!("Delta fixture"));
    assert_eq!(values[2]["value"], json!("Web fetch"));
    let (status, payload) = post(&router, VALUES, json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": "scores", "path": "scorerId"})).await?;
    assert_eq!(status, StatusCode::OK);
    let values = payload["values"]
        .as_array()
        .ok_or("scores values missing")?;
    assert_eq!(values[0]["value"], json!("hallucination"));
    assert_eq!(values[0]["count"], json!(2));
    let (status, payload) = post(&router, VALUES, json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": "feedback", "path": "feedbackType"})).await?;
    assert_eq!(status, StatusCode::OK);
    let values = payload["values"]
        .as_array()
        .ok_or("feedback values missing")?;
    assert_eq!(values.len(), 1);
    assert_eq!(values[0]["value"], json!("like"));
    assert_eq!(values[0]["count"], json!(2));
    let (status, payload) = post(&router, VALUES, json!({"timeRange":{"from":FROM,"to":TO},"predicateScope":"feedback","path":"feedbackSource"})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        payload,
        json!({"values":[{"value":"ui","count":2}],"valuesTruncated":false})
    );
    Ok(())
}

#[tokio::test]
async fn contended_discovery_returns_timeout_then_reads_after_release() -> TestResult {
    let (fixture, router) = fx().await?;
    let _saturation =
        crate::units::observability_score_aggregate_tests::DELIBERATE_ADMISSION_SATURATION
            .write()
            .await;
    seed_root(
        &fixture.pool,
        "trace-timeout",
        "root-timeout",
        "Timeout fixture",
        "Timeout entity",
        "success",
        json!({"phase":"warm"}),
        json!([]),
        ROOT_TIME,
    )
    .await?;
    let mut blocker = fixture.pool.begin().await?;
    sqlx::query("LOCK TABLE public.scarlett_ai_spans IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await?;
    let (status, payload) = post(&router, FIELDS, body_json("trace")).await?;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(
        payload,
        json!({"code":"TRACE_QUERY_EXECUTION_TIMEOUT","message":"The query exceeded its execution timeout"})
    );
    blocker.rollback().await?;
    let (status, payload) = post(&router, FIELDS, body_json("trace")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        payload["observedFields"][0]["path"],
        json!("metadata.phase")
    );
    assert_eq!(payload["observedFields"][0]["occurrences"], json!(1));
    Ok(())
}

#[tokio::test]
async fn fields_validation_envelopes_match_pinned_zod() -> TestResult {
    let (_fixture, router) = fx().await?;
    let (status, payload) = post(&router, FIELDS, json!({"predicateScope": "trace"})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(payload["code"], json!("TRACE_QUERY_INVALID"));
    assert_eq!(payload["message"], json!("The trace query is invalid"));
    let issues = payload["issues"].as_array().ok_or("issues missing")?;
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0]["code"], json!("invalid_request"));
    assert_eq!(issues[0]["path"], json!(["timeRange"]));
    assert_eq!(
        issues[0]["message"],
        json!("Invalid input: expected object, received undefined")
    );

    let (status, payload) = post(
        &router,
        FIELDS,
        json!({"timeRange": {"from": FROM, "to": FROM}, "predicateScope": "trace"}),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let issues = payload["issues"].as_array().ok_or("issues missing")?;
    assert_eq!(issues[0]["path"], json!(["timeRange"]));
    assert_eq!(
        issues[0]["message"],
        json!("`from` must be earlier than `to`")
    );

    let (status, payload) = post(
        &router,
        FIELDS,
        json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": "bogus"}),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let issues = payload["issues"].as_array().ok_or("issues missing")?;
    assert_eq!(issues[0]["path"], json!(["predicateScope"]));
    assert_eq!(
        issues[0]["message"],
        json!("Invalid option: expected one of \"trace\"|\"spans\"|\"scores\"|\"feedback\"")
    );

    let (status, payload) = post(
        &router,
        FIELDS,
        json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": "trace", "path": "name"}),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let issues = payload["issues"].as_array().ok_or("issues missing")?;
    assert_eq!(issues[0]["path"], json!([]));
    assert_eq!(issues[0]["message"], json!("Unrecognized key: \"path\""));

    let (status, payload) = post(
        &router,
        FIELDS,
        json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": "trace", "limit": 0}),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let issues = payload["issues"].as_array().ok_or("issues missing")?;
    assert_eq!(issues[0]["path"], json!(["limit"]));
    assert_eq!(
        issues[0]["message"],
        json!("Too small: expected number to be >=1")
    );

    let (status, payload) = post(
        &router,
        FIELDS,
        json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": "trace", "limit": 101}),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let issues = payload["issues"].as_array().ok_or("issues missing")?;
    assert_eq!(
        issues[0]["message"],
        json!("Too big: expected number to be <=100")
    );

    let (status, payload) = post(
        &router,
        FIELDS,
        json!({"timeRange": {"from": "2026-01-01", "to": TO}, "predicateScope": "trace"}),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let issues = payload["issues"].as_array().ok_or("issues missing")?;
    assert_eq!(issues[0]["path"], json!(["timeRange", "from"]));
    assert_eq!(issues[0]["message"], json!("Invalid ISO datetime"));

    let (status, payload) = post(&router, VALUES, json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": "trace", "path": "startedAt"})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let issues = payload["issues"].as_array().ok_or("issues missing")?;
    assert_eq!(issues[0]["path"], json!(["path"]));
    assert_eq!(
        issues[0]["message"],
        json!("Value suggestions are not available for this path")
    );

    let (status, payload) = post(
        &router,
        VALUES,
        json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": "trace", "path": ""}),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let issues = payload["issues"].as_array().ok_or("issues missing")?;
    assert_eq!(
        issues[0]["message"],
        json!("Too small: expected string to have >=1 characters")
    );
    assert_eq!(
        issues[1]["message"],
        json!("Value suggestions are not available for this path")
    );

    let (status, payload) = post(&router, VALUES, json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": "trace", "path": "metadata.env"})).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(payload["values"].is_array());
    Ok(())
}

#[test]
fn validation_uses_millisecond_ranges_and_integer_json_numbers() {
    for invalid in [
        "2026-01-01T00:00Z",
        "2026-01-01T00:00:00+00",
        "2026-01-01t00:00:00z",
        " 2026-01-01T00:00:00Z ",
        "2026-01-01T00:00:60Z",
    ] {
        let input = json!({"timeRange":{"from":invalid,"to":TO},"predicateScope":"trace"});
        assert_eq!(
            validate_discovery(Some(&input), false).map(|_| ()),
            Err(vec![super::Issue {
                path: vec!["timeRange".into(), "from".into()],
                message: "Invalid ISO datetime".into()
            }])
        );
    }
    let equal = json!({"timeRange":{"from":"2026-01-01T00:00:00.0001Z","to":"2026-01-01T00:00:00.0009Z"},"predicateScope":"trace"});
    assert_eq!(
        validate_discovery(Some(&equal), false).map(|_| ()),
        Err(vec![super::Issue {
            path: vec!["timeRange".into()],
            message: "`from` must be earlier than `to`".into()
        }])
    );
    let valid = json!({"timeRange":{"from":"2026-01-01T08:00:00.0001+08:00","to":TO},"predicateScope":"trace","path":"tags","limit":1.0});
    assert_eq!(
        validate_discovery(Some(&valid), true)
            .map(|plan| (plan.limit, plan.from_iso.timestamp_subsec_millis())),
        Ok((1, 0))
    );
    let invalid_type = json!({"timeRange":{"from":FROM,"to":TO},"predicateScope":"trace","path":"missing","search":1});
    assert_eq!(
        validate_discovery(Some(&invalid_type), true).map(|_| ()),
        Err(vec![super::Issue {
            path: vec!["search".into()],
            message: "Invalid input: expected string, received number".into()
        }])
    );
}
#[test]
fn validation_units_are_pinned() {
    assert_eq!(
        validate_discovery(
            Some(&json!({"timeRange": {"from": FROM, "to": TO}, "predicateScope": "trace"})),
            false
        )
        .map(|plan| plan.scope),
        Ok(Scope::Trace)
    );
    assert_eq!(
        validate_discovery(Some(&json!([])), false).map(|_| ()),
        Err(vec![super::Issue {
            path: vec![],
            message: "Invalid input: expected object, received array".into()
        }])
    );
    assert!(path_suggests(Scope::Trace, "metadata.env"));
    assert!(!path_suggests(Scope::Trace, "startedAt"));
    assert!(path_suggests(Scope::Scores, "scorerId"));
    assert!(!path_suggests(Scope::Feedback, "value"));
}
