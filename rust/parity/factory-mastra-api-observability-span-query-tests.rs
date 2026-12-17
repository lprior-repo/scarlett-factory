use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    http::Request,
};
use replay_db_rs::{ReplayDb, ToolPaths};
use std::error::Error;
use std::sync::Arc;
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

#[path = "factory-mastra-api-observability-span-query/cursor_tests.rs"]
mod cursor_tests;

const FULL_SCHEMA: &str = r#"
    CREATE OR REPLACE FUNCTION public.trigger_set_timestamps() RETURNS trigger
        LANGUAGE plpgsql
        AS $$
    BEGIN
        IF TG_OP = 'INSERT' THEN
            NEW."createdAt" = NOW();
            NEW."updatedAt" = NOW();
            NEW."createdAtZ" = NOW();
            NEW."updatedAtZ" = NOW();
        ELSIF TG_OP = 'UPDATE' THEN
            NEW."updatedAt" = NOW();
            NEW."updatedAtZ" = NOW();
            NEW."createdAt" = OLD."createdAt";
            NEW."createdAtZ" = OLD."createdAtZ";
        END IF;
        RETURN NEW;
    END;
    $$;

    CREATE TABLE public.mastra_ai_spans (
        "traceId" text NOT NULL,
        "spanId" text NOT NULL,
        name text NOT NULL,
        "spanType" text NOT NULL,
        "isEvent" boolean NOT NULL,
        "startedAt" timestamp without time zone NOT NULL,
        "parentSpanId" text,
        "entityType" text,
        "entityId" text,
        "entityName" text,
        "parentEntityType" text,
        "parentEntityId" text,
        "parentEntityName" text,
        "rootEntityType" text,
        "rootEntityId" text,
        "rootEntityName" text,
        "userId" text,
        "organizationId" text,
        "resourceId" text,
        "runId" text,
        "sessionId" text,
        "threadId" text,
        "requestId" text,
        environment text,
        "serviceName" text,
        scope jsonb,
        "entityVersionId" text,
        "parentEntityVersionId" text,
        "rootEntityVersionId" text,
        "experimentId" text,
        source text,
        metadata jsonb,
        tags jsonb,
        attributes jsonb,
        links jsonb,
        input jsonb,
        output jsonb,
        error jsonb,
        "endedAt" timestamp without time zone,
        "requestContext" jsonb,
        "inputPreview" text,
        "outputPreview" text,
        "errorPreview" text,
        "timeToFirstChunkMs" double precision,
        "externalParentSpanId" text,
        "resumedFromSpanId" text,
        model text,
        provider text,
        outcome text,
        "stopReason" text,
        "stopReasonContext" jsonb,
        "timeToFirstTokenMs" double precision,
        "errorCount" integer,
        "createdAt" timestamp without time zone NOT NULL,
        "updatedAt" timestamp without time zone,
        "startedAtZ" timestamp with time zone DEFAULT now(),
        "endedAtZ" timestamp with time zone DEFAULT now(),
        "createdAtZ" timestamp with time zone DEFAULT now(),
        "updatedAtZ" timestamp with time zone DEFAULT now(),
        PRIMARY KEY ("traceId", "spanId")
    );

    CREATE TRIGGER mastra_ai_spans_timestamps BEFORE INSERT OR UPDATE ON public.mastra_ai_spans
        FOR EACH ROW EXECUTE FUNCTION public.trigger_set_timestamps();

    INSERT INTO mastra_ai_spans
        ("traceId", "spanId", "parentSpanId", name, "spanType", "isEvent",
         "startedAt", "endedAt", "startedAtZ", "endedAtZ",
         "organizationId", "userId", outcome, model, provider, attributes,
         error, "stopReason", "stopReasonContext", "inputPreview", "outputPreview", "errorPreview",
         input, output)
    VALUES
        ('qa:trace', 'root-span', NULL, 'root-run', 'agent_run', false,
         '2026-01-01 10:00:00+02', '2026-01-01 10:00:05+02',
         '2026-01-01 08:00:00+00', '2026-01-01 08:00:05+00',
         'local', 'local', 'success', NULL, 'col-provider', '{"model":"attr-model"}',
         NULL, NULL, NULL, NULL, NULL, NULL,
         '{"messages":[{"role":"user","content":"hello fixture world"}]}', '{"result":"done"}'),
        ('qa:trace', 'child-one', 'root-span', 'tool-call', 'tool_call', false,
         '2026-01-01 10:00:01+02', '2026-01-01 10:00:02.500+02',
         '2026-01-01 08:00:01+00', '2026-01-01 08:00:02.5+00',
         'local', 'local', 'success', 'col-model', 'col-provider', NULL,
         NULL, NULL, NULL, repeat('x', 150), NULL, NULL,
         NULL, NULL),
        ('qa:trace', 'child-two', 'root-span', 'second-call', 'tool_call', false,
         '2026-01-01 10:00:03+02', '2026-01-01 10:00:04+02',
         '2026-01-01 08:00:03+00', '2026-01-01 08:00:04+00',
         'local', 'local', 'error', 'col-model', 'col-provider', NULL,
         '{"message":"boom"}', 'error_stop', '{"reason":"timeout"}', NULL, NULL, 'boom',
         NULL, NULL),
        ('qa:trace', 'greek-span', 'other-parent', 'ς-call', 'tool_call', false,
         '2026-01-01 10:00:05+02', '2026-01-01 10:00:06+02',
         '2026-01-01 08:00:05+00', '2026-01-01 08:00:06+00',
         'local', 'local', 'success', NULL, NULL, NULL,
         NULL, NULL, NULL, NULL, NULL, NULL,
         NULL, NULL),
        ('qa:trace', 'peer-org', 'root-span', 'other-org', 'tool_call', false,
         '2026-01-01 10:00:03+02', '2026-01-01 10:00:04+02',
         '2026-01-01 08:00:03+00', '2026-01-01 08:00:04+00',
         'peer', 'local', 'success', NULL, NULL, NULL,
         NULL, NULL, NULL, NULL, NULL, NULL,
         NULL, NULL),
        ('qa:trace', 'peer-user', 'root-span', 'other-user', 'tool_call', false,
         '2026-01-01 10:00:03+02', '2026-01-01 10:00:04+02',
         '2026-01-01 08:00:03+00', '2026-01-01 08:00:04+00',
         'local', 'peer', 'success', NULL, NULL, NULL,
         NULL, NULL, NULL, NULL, NULL, NULL,
         NULL, NULL),
        ('qa:trace', 'pending-span', 'root-span', 'pending', 'tool_call', false,
         '2026-01-01 10:00:03+02', NULL,
         '2026-01-01 08:00:03+00', '2026-01-01 08:00:04+00',
         'local', 'local', 'success', NULL, NULL, NULL,
         NULL, NULL, NULL, NULL, NULL, NULL,
         NULL, NULL);
"#;

const MINIMAL_SCHEMA: &str = r#"
    CREATE TABLE public.mastra_ai_spans (
        "traceId" text NOT NULL, "spanId" text NOT NULL,
        "organizationId" text, "userId" text,
        "startedAt" timestamp without time zone NOT NULL, "endedAt" timestamp without time zone
    );
"#;

async fn fixture_router(schema: &str, local: bool) -> Result<(ReplayDb, Router), Box<dyn Error>> {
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
    let router = if local {
        router.layer(Extension(crate::units::observability_store::LocalObservabilityForTest))
    } else {
        router
    };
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
    let (_db, router) = fixture_router(FULL_SCHEMA, true).await?;
    let (status, body) = post(&router, children_body(None, None), "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::OK);
    let spans = body["spans"].as_array().expect("spans array");
    assert_eq!(
        spans.len(),
        2,
        "pending-span excluded by endedAt IS NULL; peer-org/peer-user excluded by scope"
    );
    assert_eq!(spans[0]["spanId"], serde_json::json!("child-two"));
    assert_eq!(spans[1]["spanId"], serde_json::json!("child-one"));
    for span in spans {
        assert_eq!(span["parentSpanId"], serde_json::json!("root-span"));
        assert_eq!(span["organizationId"], serde_json::json!("local"));
    }
    assert_eq!(spans[0]["status"], serde_json::json!("error"));
    assert_eq!(spans[1]["status"], serde_json::json!("success"));
    assert_eq!(spans[0]["durationMs"].as_f64(), Some(1000.0));
    assert_eq!(spans[1]["durationMs"].as_f64(), Some(1500.0));
    assert_eq!(spans[0]["model"], serde_json::json!("col-model"));
    assert_eq!(spans[0]["provider"], serde_json::json!("col-provider"));
    assert_eq!(spans[0]["stopReasonContext"], serde_json::json!({"reason": "timeout"}));
    assert_eq!(spans[1]["inputPreview"], serde_json::json!("x".repeat(100) + "\u{2026}"));
    assert_eq!(body["page"]["next"], serde_json::Value::Null);
    Ok(())
}

#[tokio::test]
async fn spans_query_root_span_only_via_not_exists_and_duration_order() -> Result<(), Box<dyn Error>> {
    let (_db, router) = fixture_router(FULL_SCHEMA, true).await?;
    let mut body = base_body();
    body["where"] = serde_json::json!({"op": "notExists", "path": "parentSpanId"});
    let (status, body) = post(&router, body, "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::OK);
    let spans = body["spans"].as_array().expect("spans array");
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0]["spanId"], serde_json::json!("root-span"));
    assert_eq!(spans[0]["model"], serde_json::json!("attr-model"));
    assert_eq!(spans[0]["inputPreview"], serde_json::json!("hello fixture world"));

    let mut body = base_body();
    body["where"] = serde_json::json!({"op": "eq", "left": {"path": "spanType"}, "right": {"literal": "tool_call"}});
    body["orderBy"] = serde_json::json!([{"field": "durationMs", "direction": "asc"}]);
    let (status, body) = post(&router, body, "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::OK);
    let spans = body["spans"].as_array().expect("spans array");
    let ids: Vec<&str> = spans.iter().map(|span| span["spanId"].as_str().unwrap_or_default()).collect();
    assert_eq!(ids, vec!["child-two", "greek-span", "child-one"]);
    assert_eq!(spans[0]["durationMs"].as_f64(), Some(1000.0));
    assert_eq!(spans[1]["durationMs"].as_f64(), Some(1000.0));
    assert_eq!(spans[2]["durationMs"].as_f64(), Some(1500.0));
    Ok(())
}

#[tokio::test]
async fn spans_query_matches_text_predicate_and_filters_membership() -> Result<(), Box<dyn Error>> {
    let (_db, router) = fixture_router(FULL_SCHEMA, true).await?;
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
        "op": "matches",
        "left": {"path": "name"},
        "right": {"literal": "σ"}
    });
    let (status, body) = post(&router, body, "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::OK);
    let spans = body["spans"].as_array().expect("spans array");
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0]["spanId"], serde_json::json!("greek-span"));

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
    let (_db, router) = fixture_router(FULL_SCHEMA, true).await?;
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
    let (_db, router) = fixture_router(FULL_SCHEMA, true).await?;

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
    let (_db, router) = fixture_router(MINIMAL_SCHEMA, true).await?;
    let (status, body) = post(&router, base_body(), "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::NOT_IMPLEMENTED);
    assert_eq!(body["code"], serde_json::json!("SPAN_QUERY_UNSUPPORTED"));
    assert_eq!(body["message"], serde_json::json!("Span queries are not supported on this storage"));

    Ok(())
}

#[tokio::test]
async fn spans_query_reports_501_when_local_storage_disabled() -> Result<(), Box<dyn Error>> {
    let (_db, router) = fixture_router(FULL_SCHEMA, false).await?;
    let (status, body) = post(&router, base_body(), "localhost:4111").await?;
    assert_eq!(status, axum::http::StatusCode::NOT_IMPLEMENTED);
    assert_eq!(
        body["error"],
        serde_json::json!("Observability storage domain is not available")
    );
    Ok(())
}