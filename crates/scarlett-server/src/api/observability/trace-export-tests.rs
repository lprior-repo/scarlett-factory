use super::*;
use axum::{Json, Router, http::HeaderMap, routing::post};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn settings(key: &str) -> Option<String> {
    match key {
        "SCARLETT_OTLP_HEADER_ENV" => Some("authorization=TEST_COLLECTOR_TOKEN,x-project=TEST_PROJECT".into()),
        "TEST_COLLECTOR_TOKEN" => Some("Bearer sample-collector-key".into()),
        "TEST_PROJECT" => Some("demo".into()),
        _ => None,
    }
}

#[test]
fn refuses_remote_plaintext_embedded_credentials_and_unresolved_headers() {
    for url in ["http://example.org", "https://user:secret@example.org", "https://example.org/?token=value"] {
        assert!(destination::destination(|key| (key == "OTEL_EXPORTER_OTLP_ENDPOINT").then(|| url.into())).is_err());
    }
    assert!(destination::destination(|key| match key {
        "OTEL_EXPORTER_OTLP_ENDPOINT" => Some("https://example.org".into()),
        "SCARLETT_OTLP_HEADER_ENV" => Some("authorization=MISSING_TOKEN".into()),
        _ => None,
    }).is_err());
}

#[tokio::test]
async fn content_opt_in_keeps_safe_siblings_but_masks_secrets() {
    let destination = destination::destination(|key| match key {
        "OTEL_EXPORTER_OTLP_ENDPOINT" => Some("http://127.0.0.1:4318".into()),
        "SCARLETT_OTLP_INCLUDE_CONTENT" => Some("true".into()),
        _ => settings(key),
    }).unwrap().unwrap();
    let time = chrono::DateTime::<chrono::Utc>::UNIX_EPOCH.naive_utc();
    let row = Record {
        transaction_id: "1".into(), cursor_id: 1, trace_id: Some("local-trace".into()),
        span_id: Some("local-span".into()), parent_id: None, kind: Some("agent_run".into()),
        started: Some(time), ended: Some(time), failed: false,
        input: Some(json!({"prompt":"safe sentence", "nested":{"password":"private_password"}}).to_string()),
        output: None, project_id: None, run_id: None, session_id: None, provider: None, model: None,
    };
    let span = row.convert(destination.content.as_ref(), &destination.fields).unwrap();
    let value = span.attributes.iter().find(|kv| kv.key.as_str() == "input.value").unwrap().value.to_string();
    assert!(value.contains("safe sentence"));
    assert!(!value.contains("private_password"));
}

#[test]
fn configured_fields_are_masked_in_nested_exported_content() {
    let destination = destination::destination(|key| match key {
        "OTEL_EXPORTER_OTLP_ENDPOINT" => Some("http://127.0.0.1:4318".into()),
        "SCARLETT_OTLP_INCLUDE_CONTENT" => Some("true".into()),
        "SCARLETT_OTLP_MASK_FIELDS" => Some("customerCode".into()),
        _ => None,
    }).unwrap().unwrap();
    let time = chrono::DateTime::<chrono::Utc>::UNIX_EPOCH.naive_utc();
    let row = Record {
        transaction_id: "1".into(), cursor_id: 1, trace_id: Some("trace".into()),
        span_id: Some("span".into()), parent_id: None, kind: Some("agent_run".into()),
        started: Some(time), ended: Some(time), failed: false,
        input: Some(json!({"items":[{"CustomerCode":"confidential-value","safe":"visible"}]}).to_string()),
        output: None, project_id: None, run_id: None, session_id: None, provider: None, model: None,
    };
    let span = row.convert(destination.content.as_ref(), &destination.fields).unwrap();
    let value = span.attributes.iter().find(|kv| kv.key.as_str() == "input.value").unwrap().value.to_string();
    assert!(value.contains("visible"));
    assert!(!value.contains("confidential-value"));
}

const INSERT: &str = r#"INSERT INTO public.scarlett_ai_spans
    ("traceId", "spanId", "parentSpanId", name, "spanType", "isEvent", "startedAt", "endedAt", "createdAt",
     "organizationId", project_id, input, output, attributes, error)
    SELECT '0123456789abcdef0123456789abcdef', id, parent, 'private_name', kind, false,
           '2026-01-01', '2026-01-01 00:00:01', now(), 'local', $1,
           '{"prompt":"private_input","password":"private_password"}'::jsonb, '{"text":"private_output"}'::jsonb,
           '{"token":"private_attribute"}'::jsonb,
           CASE WHEN kind='tool_call' THEN '{"message":"private_error"}'::jsonb END
    FROM (VALUES ('1111111111111111',NULL,'workflow_run'),
                 ('2222222222222222','1111111111111111','agent_run'),
                 ('3333333333333333','2222222222222222','model_generation'),
                 ('4444444444444444','2222222222222222','tool_call')) spans(id,parent,kind)"#;

#[tokio::test]
async fn collector_transient_failure_retries_batch() -> TestResult {
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1/traces", listener.local_addr()?);
    let attempts = Arc::new(AtomicUsize::new(0));
    let count = attempts.clone();
    let (send, mut received) = mpsc::channel(1);
    let app = Router::new().route("/v1/traces", post(move |Json(payload): Json<Value>| {
        let count = count.clone();
        let send = send.clone();
        async move {
            if count.fetch_add(1, Ordering::SeqCst) < 4 {
                return axum::http::StatusCode::SERVICE_UNAVAILABLE;
            }
            let _ = send.send(payload).await;
            axum::http::StatusCode::OK
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let destination = destination::destination(|key| (key == "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT").then(|| endpoint.clone())).unwrap().unwrap();
    let time = chrono::DateTime::<chrono::Utc>::UNIX_EPOCH.naive_utc();
    let row = Record {
        transaction_id: "1".into(), cursor_id: 1, trace_id: Some("trace".into()),
        span_id: Some("span".into()), parent_id: None, kind: Some("agent_run".into()),
        started: Some(time), ended: Some(time), failed: false, input: None, output: None,
        project_id: None, run_id: None, session_id: None, provider: None, model: None,
    };
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&db.url()).await?;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    let (queue, receiver) = mpsc::channel(1);
    let span = row.convert(None, &[]);
    queue.send(Delivery { span, transaction: "1".into(), cursor: 1 }).await?;
    drop(queue);
    timeout(Duration::from_secs(10), deliver(destination.exporter, receiver, pool, "retry".into())).await?;
    let body = received.try_recv()?;
    assert_eq!(body["resourceSpans"][0]["scopeSpans"][0]["spans"][0]["name"], "agent_run");
    assert!(attempts.load(Ordering::SeqCst) >= 5);
    server.abort();
    Ok(())
}

#[tokio::test]
async fn shutdown_delivers_committed_hierarchy_in_one_scrubbed_authenticated_batch() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&db.url()).await?;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    super::super::install_for_test(&pool).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let (send, mut received) = mpsc::channel(4);
    let app = Router::new().route("/v1/traces", post(move |headers: HeaderMap, Json(payload): Json<Value>| {
        let send = send.clone();
        async move {
            send.send((headers, payload)).await.unwrap();
            Json(json!({}))
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let destination = destination::destination(|key| match key {
        "OTEL_EXPORTER_OTLP_ENDPOINT" => Some(base.clone()),
        _ => settings(key),
    }).unwrap().unwrap();
    let mut rollback = pool.begin().await?;
    let discarded = INSERT.replace("0123456789abcdef0123456789abcdef", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    sqlx::query(&discarded).bind(super::super::FIXTURE_PROJECT).execute(&mut *rollback).await?;
    rollback.rollback().await?;
    sqlx::query(INSERT).bind(super::super::FIXTURE_PROJECT).execute(&pool).await?;
    let worker = TraceExport::launch(pool.clone(), destination).await?;
    worker.shutdown().await;
    server.abort();
    let (headers, body) = received.try_recv()?;
    assert_eq!(headers["authorization"], "Bearer sample-collector-key");
    assert_eq!(headers["x-project"], "demo");
    assert!(!body.to_string().contains("private_"));
    assert!(!body.to_string().contains("sample-collector-key"));
    let spans = body["resourceSpans"][0]["scopeSpans"][0]["spans"].as_array().ok_or("missing spans")?;
    assert_eq!(spans.len(), 4);
    for (name, id, parent) in [("workflow_run","1111111111111111",None),
        ("agent_run","2222222222222222",Some("1111111111111111")),
        ("model_generation","3333333333333333",Some("2222222222222222")),
        ("tool_call","4444444444444444",Some("2222222222222222"))] {
        let span = spans.iter().find(|s| s["name"] == name).ok_or("missing operation")?;
        assert_eq!(span["traceId"], "0123456789abcdef0123456789abcdef");
        assert_eq!(span["spanId"], id);
        if let Some(parent) = parent { assert_eq!(span["parentSpanId"], parent); }
        assert_eq!(span["status"]["code"], if name == "tool_call" { 2 } else { 1 });
    }
    assert!(received.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn shutdown_and_restart_do_not_skip_an_older_open_transaction() -> TestResult {
    const FIRST: &str = "0123456789abcdef0123456789abcdef";
    const OLDER: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const NEWER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&db.url()).await?;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    super::super::install_for_test(&pool).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1/traces", listener.local_addr()?);
    let (send, mut received) = mpsc::channel(16);
    let app = Router::new().route("/v1/traces", post(move |Json(payload): Json<Value>| {
        let send = send.clone();
        async move {
            send.send(payload).await.expect("collector receiver is live");
            Json(json!({}))
        }
    }));
    let mut server = tokio::task::JoinSet::new();
    server.spawn(async move { axum::serve(listener, app).await });
    let destination = || {
        destination::destination(|key| {
            (key == "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT").then(|| endpoint.clone())
        }).expect("valid collector settings").expect("collector configured")
    };
    let project = super::super::FIXTURE_PROJECT;
    sqlx::query(INSERT).bind(project).execute(&pool).await?;
    let mut older = pool.begin().await?;
    sqlx::query(&INSERT.replace(FIRST, OLDER)).bind(project).execute(&mut *older).await?;
    sqlx::query(&INSERT.replace(FIRST, NEWER)).bind(project).execute(&pool).await?;

    TraceExport::launch(pool.clone(), destination()).await?.shutdown().await;
    assert_eq!(received_trace_ids(&mut received), [FIRST; 4]);

    older.commit().await?;
    TraceExport::launch(pool, destination()).await?.shutdown().await;
    let mut trace_ids = received_trace_ids(&mut received);
    trace_ids.sort_unstable();
    assert_eq!(trace_ids, [OLDER, OLDER, OLDER, OLDER, NEWER, NEWER, NEWER, NEWER]);
    Ok(())
}

fn received_trace_ids(received: &mut mpsc::Receiver<Value>) -> Vec<String> {
    let mut ids = Vec::new();
    while let Ok(body) = received.try_recv() {
        for span in body["resourceSpans"][0]["scopeSpans"][0]["spans"].as_array().expect("OTLP spans") {
            ids.push(span["traceId"].as_str().expect("OTLP trace ID").to_owned());
        }
    }
    ids
}

#[tokio::test]
async fn full_queue_waits_until_all_spans_are_received() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&db.url()).await?;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    super::super::install_for_test(&pool).await?;
    let start: String = sqlx::query_scalar("SELECT pg_snapshot_xmax(pg_current_snapshot())::text")
        .fetch_one(&pool).await?;
    sqlx::query(INSERT).bind(super::super::FIXTURE_PROJECT).execute(&pool).await?;
    let (queue, mut receiver) = mpsc::channel(1);
    let (stop, shutdown) = oneshot::channel();
    let worker = tokio::spawn(forward(pool, start, 0, None, Vec::new(), queue, shutdown));
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut ids = Vec::new();
    for _ in 0..4 {
        let span = timeout(Duration::from_secs(3), receiver.recv()).await?.ok_or("feed closed")?.span.ok_or("no span")?;
        ids.push(span.span_context.span_id().to_string());
    }
    ids.sort();
    assert_eq!(ids, ["1111111111111111", "2222222222222222", "3333333333333333", "4444444444444444"]);
    let _ = stop.send(());
    timeout(Duration::from_secs(3), worker).await??;
    Ok(())
}

#[tokio::test]
async fn later_transaction_wins_when_its_sequence_is_smaller() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&db.url()).await?;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    super::super::install_for_test(&pool).await?;
    sqlx::query(INSERT).bind(super::super::FIXTURE_PROJECT).execute(&pool).await?;
    let mut old = pool.begin().await?;
    let old_id: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text").fetch_one(&mut *old).await?;
    let insert = "INSERT INTO public.scarlett_branch_changes (trace_id, span_id, organization_id, project_id) VALUES ($1, $2, 'local', $3)";
    sqlx::query(insert).bind("0123456789abcdef0123456789abcdef").bind("1111111111111111")
        .bind(super::super::FIXTURE_PROJECT).execute(&pool).await?;
    sqlx::query(insert).bind("0123456789abcdef0123456789abcdef").bind("1111111111111111")
        .bind(super::super::FIXTURE_PROJECT).execute(&mut *old).await?;
    old.commit().await?;
    let rows = sqlx::query_as::<_, Record>(PAGE).bind(&old_id).bind(0_i64)
        .bind(false).bind(PAGE_LIMIT).fetch_all(&pool).await?;
    let exported: Vec<_> = rows.into_iter().filter(|row| row.span_id.is_some()).collect();
    assert_eq!(exported.len(), 1);
    assert_ne!(exported[0].transaction_id, old_id);
    assert_eq!(exported[0].span_id.as_deref(), Some("1111111111111111"));
    Ok(())
}

#[tokio::test]
async fn unavailable_collector_cannot_hold_a_database_write() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = sqlx::postgres::PgPoolOptions::new().max_connections(1).connect(&db.url()).await?;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    super::super::install_for_test(&pool).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1/traces", listener.local_addr()?);
    let destination = destination::destination(|k| (k == "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT")
        .then(|| endpoint.clone())).unwrap().unwrap();
    let worker = TraceExport::launch(pool.clone(), destination).await?;
    sqlx::query(INSERT).bind(super::super::FIXTURE_PROJECT).execute(&pool).await?;
    let (socket, _) = timeout(Duration::from_secs(3), listener.accept()).await??;
    let write = sqlx::query(r#"UPDATE scarlett_ai_spans SET outcome='complete' WHERE "spanType"='agent_run'"#).execute(&pool);
    assert_eq!(timeout(Duration::from_millis(500), write).await??.rows_affected(), 1);
    drop(socket);
    drop(listener);
    worker.shutdown().await;
    Ok(())
}
