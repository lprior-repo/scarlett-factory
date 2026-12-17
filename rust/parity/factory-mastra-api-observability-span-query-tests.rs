
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use replay_db_rs::{ReplayDb, ToolPaths};
use std::error::Error;
use std::sync::Arc;
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

const FULL_SCHEMA: &str = r#"
    CREATE TABLE public.mastra_span_events (
        "cursorId" bigint GENERATED ALWAYS AS IDENTITY,
        "traceId" text NOT NULL, "spanId" text NOT NULL,
        "parentSpanId" text, name text NOT NULL, "spanType" text NOT NULL,
        "isEvent" boolean NOT NULL DEFAULT false, "isPending" boolean NOT NULL DEFAULT false,
        "startedAt" timestamptz NOT NULL, "endedAt" timestamptz NOT NULL,
        "experimentId" text, "entityType" text, "entityId" text, "entityName" text, "entityVersionId" text,
        "parentEntityType" text, "parentEntityId" text, "parentEntityName" text, "parentEntityVersionId" text,
        "rootEntityType" text, "rootEntityId" text, "rootEntityName" text, "rootEntityVersionId" text,
        "userId" text, "organizationId" text, "resourceId" text, "runId" text, "sessionId" text, "threadId" text,
        "requestId" text, environment text, "serviceName" text, "executionSource" text,
        model text, provider text, outcome text, "stopReason" text, "stopReasonContext" jsonb,
        "timeToFirstChunkMs" double precision, "timeToFirstTokenMs" double precision,
        "errorCount" integer, tags text[] DEFAULT '{}',
        "metadataRaw" jsonb, scope jsonb, attributes jsonb, links jsonb,
        input jsonb, output jsonb, error jsonb, "requestContext" jsonb, "metadataSearch" jsonb,
        "inputPreview" text, "outputPreview" text, "errorPreview" text
    );
    INSERT INTO mastra_span_events
        ("traceId", "spanId", "parentSpanId", name, "spanType", "startedAt", "endedAt",
         "organizationId", "userId", outcome, model, provider, input, output, attributes,
         error, "stopReason", "stopReasonContext", "errorPreview", "inputPreview")
    VALUES
        ('qa:trace', 'root-span', NULL, 'root-run', 'agent_run',
         '2026-01-01 10:00:00+02', '2026-01-01 10:00:05+02',
         'local', 'local', 'success', 'col-model', 'col-provider',
         '{"messages":[{"role":"user","content":"hello fixture world"}]}', '{"result":"done"}',
         '{"model":"attr-model"}', NULL, NULL, NULL, NULL, NULL),
        ('qa:trace', 'child-one', 'root-span', 'tool-call', 'tool_call',
         '2026-01-01 10:00:01+02', '2026-01-01 10:00:02.500+02',
         'local', 'local', 'success', 'col-model', 'col-provider',
         NULL, NULL, NULL, NULL, NULL, NULL, NULL, 'stored preview one'),
        ('qa:trace', 'child-two', 'root-span', 'second-call', 'tool_call',
         '2026-01-01 10:00:03+02', '2026-01-01 10:00:04+02',
         'local', 'local', 'error', 'col-model', 'col-provider',
         NULL, NULL, NULL, '{"message":"boom"}', 'error_stop', '{"reason":"timeout"}', 'boom', NULL),
        ('qa:trace', 'peer-org', 'root-span', 'other-org', 'tool_call',
         '2026-01-01 10:00:03+02', '2026-01-01 10:00:04+02',
         'peer', 'local', 'success', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL),
        ('qa:trace', 'peer-user', 'root-span', 'other-user', 'tool_call',
         '2026-01-01 10:00:03+02', '2026-01-01 10:00:04+02',
         'local', 'peer', 'success', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL),
        ('qa:trace', 'pending-span', 'root-span', 'pending', 'tool_call',
         '2026-01-01 10:00:03+02', '2026-01-01 10:00:04+02',
         'local', 'local', 'success', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL);
    UPDATE mastra_span_events SET "isPending" = true WHERE "spanId" = 'pending-span';
"#;

const MINIMAL_SCHEMA: &str = r#"
    CREATE TABLE public.mastra_span_events (
        "cursorId" bigint GENERATED ALWAYS AS IDENTITY,
        "traceId" text NOT NULL, "spanId" text NOT NULL,
        "organizationId" text, "userId" text,
        "isPending" boolean NOT NULL DEFAULT false,
        "startedAt" timestamptz NOT NULL, "endedAt" timestamptz NOT NULL
    );
"#;

async fn fixture_router(schema: &str) -> Result<(ReplayDb, Router), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
    let (_stop, stopped) = watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(storage.pool.clone(), stopped);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    );
    db.apply(schema).await?;
    Ok((db, router))
}

async fn post(
    router: &Router,
    body: serde_json::Value,
    host: &str,
) -> Result<(axum::http::StatusCode, serde_json::Value), Box<dyn Error>> {
    let req = Request::builder()
        .method("POST")
        .uri("/api/observability/spans/query")
        .header("host", host)
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let res = router.clone().oneshot(req).await?;
    let status = res.status();
    let bytes = to_bytes(res.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

fn base_body() -> serde_json::Value {
    serde_json::json!({
        "timeRange": {"from": "2026-01-01T07:00:00Z", "to": "2026-01-01T11:00:00Z"}
    })
}

fn children_body(limit: Option<u32>, after: Option<String>) -> serde_json::Value {
    let mut body = base_body();
    body["where"] = serde_json::json!({
        "op": "eq",
        "left": {"path": "parentSpanId"},
        "right": {"literal": "root-span"}
    });
    let mut page = serde_json::Map::new();
    if let Some(limit) = limit {
        page.insert("limit".to_owned(), serde_json::json!(limit));
    }
    if let Some(after) = after {
        page.insert("after".to_owned(), serde_json::json!(after));
    }
    if !page.is_empty() {
        body["page"] = serde_json::Value::Object(page);
    }
    body
}

#[tokio::test]
async fn spans_query_returns_scoped_non_root_children_ordered_by_started_at() -> Result<(), Box<dyn Error>> {
    let (_db, router) = fixture_router(FULL_SCHEMA).await?;
    let (status, body) = post(&router, children_body(None, None), "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::OK);
    let spans = body["spans"].as_array().expect("spans array");
    assert_eq!(spans.len(), 2, "only local org/user non-pending children of root-span");
    assert_eq!(spans[0]["spanId"], serde_json::json!("child-two"));
    assert_eq!(spans[1]["spanId"], serde_json::json!("child-one"));
    for span in spans {
        assert_eq!(span["parentSpanId"], serde_json::json!("root-span"));
        assert_eq!(span["organizationId"], serde_json::json!("local"));
    }
    assert_eq!(spans[0]["status"], serde_json::json!("error"));
    assert_eq!(spans[1]["status"], serde_json::json!("success"));
    assert_eq!(spans[0]["durationMs"], serde_json::json!(1000));
    assert_eq!(spans[1]["durationMs"], serde_json::json!(1500));
    assert_eq!(spans[0]["model"], serde_json::json!("col-model"));
    assert_eq!(spans[0]["provider"], serde_json::json!("col-provider"));
    assert_eq!(spans[0]["stopReasonContext"], serde_json::json!({"reason": "timeout"}));
    assert_eq!(spans[1]["inputPreview"], serde_json::json!("stored preview one"));
    assert_eq!(body["page"]["next"], serde_json::Value::Null);
    Ok(())
}

#[tokio::test]
async fn spans_query_root_span_only_via_not_exists_and_duration_order() -> Result<(), Box<dyn Error>> {
    let (_db, router) = fixture_router(FULL_SCHEMA).await?;
    let mut body = base_body();
    body["where"] = serde_json::json!({"op": "notExists", "path": "parentSpanId"});
    let (status, body) = post(&router, body, "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::OK);
    let spans = body["spans"].as_array().expect("spans array");
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0]["spanId"], serde_json::json!("root-span"));

    let mut body = base_body();
    body["where"] = serde_json::json!({"op": "eq", "left": {"path": "spanType"}, "right": {"literal": "tool_call"}});
    body["orderBy"] = serde_json::json!([{"field": "durationMs", "direction": "asc"}]);
    let (status, body) = post(&router, body, "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::OK);
    let spans = body["spans"].as_array().expect("spans array");
    let ids: Vec<&str> = spans.iter().map(|span| span["spanId"].as_str().unwrap_or_default()).collect();
    assert_eq!(ids, vec!["child-two", "child-one"]);
    assert_eq!(spans[0]["durationMs"], serde_json::json!(1000));
    assert_eq!(spans[1]["durationMs"], serde_json::json!(1500));
    Ok(())
}

#[tokio::test]
async fn spans_query_matches_text_predicate_and_filters_membership() -> Result<(), Box<dyn Error>> {
    let (_db, router) = fixture_router(FULL_SCHEMA).await?;
    let mut body = base_body();
    body["where"] = serde_json::json!({
        "op": "matches",
        "left": {"path": "name"},
        "right": {"literal": "second"}
    });
    let (status, body) = post(&router, body, "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::OK);
    let spans = body["spans"].as_array().expect("spans array");
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0]["spanId"], serde_json::json!("child-two"));

    let mut body = base_body();
    body["where"] = serde_json::json!({
        "op": "in",
        "value": {"path": "outcome"},
        "set": [{"literal": "error"}]
    });
    let (status, body) = post(&router, body, "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::OK);
    let spans = body["spans"].as_array().expect("spans array");
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0]["spanId"], serde_json::json!("child-two"));
    Ok(())
}

#[tokio::test]
async fn spans_query_cursor_paginates_and_detects_conflicts() -> Result<(), Box<dyn Error>> {
    let (_db, router) = fixture_router(FULL_SCHEMA).await?;
    let (status, body) = post(&router, children_body(Some(1), None), "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::OK);
    let spans = body["spans"].as_array().expect("spans array");
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0]["spanId"], serde_json::json!("child-two"));
    let next = body["page"]["next"].as_str().expect("next cursor").to_owned();

    let (status, body) = post(&router, children_body(Some(1), Some(next.clone())), "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::OK);
    let spans = body["spans"].as_array().expect("spans array");
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0]["spanId"], serde_json::json!("child-one"));
    assert_eq!(body["page"]["next"], serde_json::Value::Null);

    let mut conflict = children_body(Some(1), Some(next));
    conflict["timeRange"]["from"] = serde_json::json!("2026-01-01T06:00:00Z");
    let (status, body) = post(&router, conflict, "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::CONFLICT);
    assert_eq!(body["code"], serde_json::json!("TRACE_QUERY_CURSOR_CONFLICT"));

    let (status, body) = post(&router, children_body(Some(1), Some("not!!valid".to_owned())), "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], serde_json::json!("TRACE_QUERY_CURSOR_MALFORMED"));
    Ok(())
}

#[tokio::test]
async fn spans_query_rejects_invalid_contracts_with_422_and_401() -> Result<(), Box<dyn Error>> {
    let (_db, router) = fixture_router(FULL_SCHEMA).await?;

    let mut body = base_body();
    body["bogus"] = serde_json::json!(1);
    let (status, body) = post(&router, body, "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["code"], serde_json::json!("TRACE_QUERY_INVALID"));
    assert_eq!(body["message"], serde_json::json!("The span query is invalid"));
    assert_eq!(body["issues"][0]["path"], serde_json::json!([]));

    let mut body = base_body();
    body["timeRange"]["from"] = serde_json::json!("2026-01-01T11:00:00Z");
    let (status, body) = post(&router, body, "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["issues"][0]["path"], serde_json::json!(["timeRange"]));

    let mut body = base_body();
    body["where"] = serde_json::json!({
        "op": "eq",
        "left": {"path": "metadata.foo"},
        "right": {"literal": "x"}
    });
    let (status, body) = post(&router, body, "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["issues"][0]["code"], serde_json::json!("field_not_allowed"));

    let mut body = base_body();
    body["where"] = serde_json::json!({
        "op": "eq",
        "left": {"path": "spanType"},
        "right": {"literal": 42}
    });
    let (status, body) = post(&router, body, "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["issues"][0]["code"], serde_json::json!("invalid_literal"));
    assert_eq!(body["issues"][0]["path"], serde_json::json!(["where", "right", "literal"]));

    let (status, body) = post(&router, base_body(), "example.com").await?;
    assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"], serde_json::json!("unauthorized"));
    Ok(())
}

#[tokio::test]
async fn spans_query_reports_501_when_columns_missing() -> Result<(), Box<dyn Error>> {
    let (_db, router) = fixture_router(MINIMAL_SCHEMA).await?;
    let (status, body) = post(&router, base_body(), "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::NOT_IMPLEMENTED);
    assert_eq!(body["code"], serde_json::json!("SPAN_QUERY_UNSUPPORTED"));
    assert_eq!(body["message"], serde_json::json!("Span queries are not supported on this storage"));

    Ok(())
}
