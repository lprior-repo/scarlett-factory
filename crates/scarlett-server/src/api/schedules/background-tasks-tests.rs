use std::{
    error::Error,
    time::{Duration, Instant},
};

use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use chrono::{Local, SecondsFormat, TimeZone, Utc};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json, value::RawValue};
use sqlx::PgPool;
use tokio::{
    sync::{Mutex, MutexGuard},
    time::timeout,
};
use tower::ServiceExt;
use url::Url;

use super::BackgroundTaskReads;
use crate::units::agent_controller::test_support::storage_at;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

static ROUTER_CASE: Mutex<()> = Mutex::const_new(());

#[path = "background-task-identity-tests.rs"]
mod identity_tests;

#[tokio::test]
async fn task_stream_follows_the_scoped_checkpoint_through_resume() -> TestResult {
    use futures_util::StreamExt;
    use scarlett_schedules::{ProjectScope, postgres::physical_id};
    let (db, _, _serial) = fixture("").await?;
    let (pool, router) = mounted_router(&Url::parse(&db.url())?, None);
    let project = uuid::Uuid::new_v4();
    let scope = ProjectScope { org: "local".into(), project };
    sqlx::query("INSERT INTO projects (id, org_id, created_by, name) VALUES ($1,'local','local','tasks')")
        .bind(project).execute(&pool).await?;
    let key = physical_id(&scope, "paused");
    sqlx::query(r#"INSERT INTO public.scarlett_background_tasks
        (id,org_id,project_id,tool_call_id,tool_name,agent_id,run_id,status,args,suspend_payload,
         retry_count,max_retries,timeout_ms,"createdAt","suspendedAt")
        VALUES ($1,'local',$2,'call','build','agent','run','suspended','{}','{"prompt":"approve"}',
                0,3,7000,'2026-01-01','2026-01-02')"#)
        .bind(&key).bind(project).execute(&pool).await?;
    let request = |method, path: &str, body| Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method).uri(path)
        .header(header::HOST, "localhost").header(header::ORIGIN, "http://localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-scarlett-project", project.to_string()).body(body);
    let response = router.clone().oneshot(request(Method::GET, "/api/background-tasks/stream?taskId=paused", Body::empty())?).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let mut events = response.into_body().into_data_stream();
    let snapshot = timeout(Duration::from_secs(3), events.next()).await?.ok_or("no snapshot")??;
    assert!(std::str::from_utf8(&snapshot)?.contains("background-task-suspended"));
    let resume = || request(Method::POST, "/api/background-tasks/paused/resume", Body::from(r#"{"resumeData":{"answer":"yes"}}"#));
    let response = router.clone().oneshot(resume()?).await?;
    let task = json_response(response, StatusCode::OK).await?;
    assert_eq!(task["status"], "running");
    assert_eq!(task["id"], "paused");
    let event = timeout(Duration::from_secs(3), events.next()).await?.ok_or("no resume")??;
    let event: Value = serde_json::from_str(std::str::from_utf8(&event)?.trim().strip_prefix("data: ").ok_or("expected SSE data")?)?;
    assert_eq!(event["type"], "background-task-resumed");
    assert_eq!(event["payload"]["taskId"], "paused");
    assert_eq!(event["payload"]["resumeData"]["answer"], "yes");
    assert_eq!(router.oneshot(resume()?).await?.status(), StatusCode::CONFLICT);
    Ok(())
}
const PATH: &str = "/api/background-tasks";
const MISSING: &str = "Background task not found";
const TASK_ROWS: &str = r#"
    INSERT INTO public.scarlett_background_tasks
       (id, tool_call_id, tool_name, agent_id, run_id, thread_id, resource_id, status,
        args, result, error, suspend_payload, retry_count, max_retries, timeout_ms,
        "createdAt", "startedAt", "completedAt", "suspendedAt", "ownerId", "leaseExpiresAt", "expiresAt", metadata,
        "createdAtZ", "startedAtZ", "completedAtZ", "suspendedAtZ", "leaseExpiresAtZ", "expiresAtZ")
    VALUES
       ('archived/task', 'call-1', 'build', 'agent-a', 'run-a', 'thread-a', 'resource-a', 'completed',
        '{"nested":{"keepNull":null},"branch":"main"}', '{"revision":"abc"}', NULL, NULL, 2, 4, 5000,
        '2026-01-01', '2026-01-04', '2026-01-05', NULL, NULL, NULL, '2026-02-05', '{"source":"archive"}',
        '2026-01-01T03:04:05.006+02', '2026-01-04T00:00:00Z', '2026-01-05T00:00:00Z', NULL, NULL, '2026-02-05T02:00:00+02'),
       ('failed', 'call-2', 'test', 'agent-a', 'run-b', 'thread-a', 'resource-a', 'failed',
        '{}', NULL, '{"message":"tool failed","stack":"fixture stack"}', NULL, 1, 2, 6000,
        '2026-01-02', '2026-01-03', '2026-01-04', NULL, 'resource-b', '2026-01-04 01:00', NULL, NULL,
        NULL, NULL, NULL, NULL, NULL, '2026-02-10T00:00:00Z'),
       ('cancelled', 'call-3', 'build', 'agent-b', 'run-a', 'thread-b', 'resource-b', 'cancelled',
        '{}', NULL, NULL, '{"prompt":"stored history"}', 0, 3, 7000,
        '2026-01-03', '2026-01-06', '2026-01-07', '2026-01-06 16:00', 'resource-a', NULL, NULL, NULL,
        NULL, NULL, NULL, '2026-01-06T18:00:00+02', NULL, NULL),
       ('unscoped', 'call-4', 'test', 'agent-b', 'run-b', NULL, NULL, 'completed',
        'null', to_jsonb(to_jsonb('42'::text)::text), 'null', NULL, 0, 3, 3000,
        '2026-01-04', NULL, '2026-01-06', NULL, NULL, NULL, NULL, NULL,
        NULL, NULL, NULL, NULL, NULL, NULL);
"#;

async fn fixture(sql: &str) -> TestResult<(ReplayDb, Url, MutexGuard<'static, ()>)> {
    let serial = ROUTER_CASE.lock().await;
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let writer = PgPool::connect(&db.url()).await?;
    crate::fresh_schema::ensure_public_schema(&mut *writer.acquire().await?).await?;
    sqlx::raw_sql(sql).execute(&writer).await?;
    sqlx::raw_sql("CREATE ROLE task_http_reader LOGIN; GRANT USAGE ON SCHEMA public TO task_http_reader; GRANT SELECT ON public.scarlett_background_tasks TO task_http_reader; GRANT SELECT ON public.projects TO task_http_reader;")
        .execute(&writer)
        .await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name) VALUES ('11111111-1111-1111-1111-111111111111'::uuid, 'local', 'test', 'test'), ('22222222-2222-2222-2222-222222222222'::uuid, 'local', 'test', 'other') ON CONFLICT (id) DO NOTHING",
    )
    .execute(&writer)
    .await?;
    sqlx::query("UPDATE public.scarlett_background_tasks SET org_id = 'local', project_id = '11111111-1111-1111-1111-111111111111'::uuid WHERE project_id IS NULL")
        .execute(&writer).await?;
    writer.close().await;
    let mut reader = Url::parse(&db.url())?;
    reader
        .set_username("task_http_reader")
        .map_err(|()| "could not set test read role")?;
    Ok((db, reader, serial))
}

fn mounted_router(reader: &Url, setting: Option<&str>) -> (PgPool, Router) {
    let storage = storage_at(reader.as_str());
    let pool = storage.pool.clone();
    let router = crate::units::test_app(storage)
        .layer(Extension(BackgroundTaskReads::from_setting(setting)));
    (pool, router)
}

async fn routed(
    router: &Router,
    method: Method,
    path: &str,
    host: &str,
    origin: &str,
    body: Option<&str>,
) -> TestResult<Response> {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header(header::HOST, host)
        .header(header::ORIGIN, origin)
        .header("x-scarlett-project", "11111111-1111-1111-1111-111111111111");
    if body.is_some() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    let request =
        builder.body(body.map_or_else(Body::empty, |body| Body::from(body.to_owned())))?;
    Ok(router
        .clone()
        .oneshot(crate::units::route_on_hono_path(request))
        .await?)
}

async fn request(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<&str>,
) -> TestResult<Response> {
    routed(
        router,
        method,
        path,
        "localhost:4112",
        "http://localhost:4112",
        body,
    )
    .await
}

async fn json_response(response: Response, expected_status: StatusCode) -> TestResult<Value> {
    let status = response.status();
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    let value: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await?)?;
    assert_eq!(status, expected_status, "{value}");
    Ok(value)
}

async fn get(router: &Router, path: &str, status: StatusCode) -> TestResult<Value> {
    json_response(request(router, Method::GET, path, None).await?, status).await
}

async fn assert_list(router: &Router, query: &str, ids: &[&str], total: i64) -> TestResult {
    let body = get(router, &format!("{PATH}{query}"), StatusCode::OK).await?;
    let actual: Vec<_> = body["tasks"]
        .as_array()
        .expect("tasks array")
        .iter()
        .map(|task| task["id"].as_str().expect("task ID"))
        .collect();
    assert_eq!(actual, ids, "query {query}");
    assert_eq!(body["total"], total, "query {query}");
    Ok(())
}

#[tokio::test]
async fn background_task_reads_default_is_unconfigured_even_with_persisted_rows() -> TestResult {
    let (db, reader, _serial) = fixture(TASK_ROWS).await?;
    let (_, router) = mounted_router(&reader, None);
    assert_eq!(
        get(&router, PATH, StatusCode::OK).await?,
        json!({"tasks":[], "total":0})
    );
    assert_list(&router, "?resourceId=resource-a", &[], 0).await?;
    assert_eq!(
        get(
            &router,
            "/api/background-tasks/archived%2Ftask",
            StatusCode::NOT_FOUND
        )
        .await?,
        json!({"error": MISSING})
    );
    assert_eq!(
        get(
            &router,
            "/api/background-tasks?page=invalid",
            StatusCode::BAD_REQUEST
        )
        .await?,
        json!({"error":"Invalid query parameters","issues":[{"field":"page","message":"Invalid input: expected number, received NaN"}]})
    );
    db.apply("REVOKE SELECT ON public.scarlett_background_tasks FROM task_http_reader").await?;
    let (_, enabled) = mounted_router(&reader, Some("yes"));
    for path in [PATH, "/api/background-tasks/archived%2Ftask"] {
        assert_eq!(
            get(&enabled, path, StatusCode::INTERNAL_SERVER_ERROR).await?,
            json!({"error":"Internal server error"})
        );
    }
    Ok(())
}

#[tokio::test]
async fn background_task_reads_reloads_rows_and_wire_fields_on_a_fresh_router_and_pool()
-> TestResult {
    let (_db, reader, _serial) = fixture(TASK_ROWS).await?;
    let (first_pool, first) = mounted_router(&reader, Some("yes"));
    let path = "/api/background-tasks/archived%2Ftask";
    let archived = json!({
        "id":"archived/task", "status":"completed", "toolName":"build", "toolCallId":"call-1",
        "args":{"nested":{"keepNull":null},"branch":"main"}, "agentId":"agent-a",
        "threadId":"thread-a", "resourceId":"resource-a", "runId":"run-a",
        "result":{"revision":"abc"}, "createdAt":"2026-01-01T01:04:05.006Z",
        "startedAt":"2026-01-04T00:00:00.000Z", "completedAt":"2026-01-05T00:00:00.000Z",
        "retryCount":2, "maxRetries":4, "timeoutMs":5000
    });
    let list = get(
        &first,
        "/api/background-tasks?toolCallId=call-1",
        StatusCode::OK,
    )
    .await?;
    assert_eq!(list, json!({"tasks":[archived],"total":1}));
    for field in ["ownerId", "leaseExpiresAt", "expiresAt", "metadata"] {
        assert!(
            list["tasks"][0].get(field).is_none(),
            "undeclared response field {field}"
        );
    }
    let detail = get(&first, path, StatusCode::OK).await?;
    assert_eq!(detail, archived);
    for field in ["ownerId", "leaseExpiresAt", "expiresAt", "metadata"] {
        assert!(
            detail.get(field).is_none(),
            "undeclared response field {field}"
        );
    }
    drop(first);
    first_pool.close().await;
    let (_, reopened) = mounted_router(&reader, Some("yes"));
    assert_eq!(get(&reopened, path, StatusCode::OK).await?, archived);
    let failed = get(&reopened, "/api/background-tasks/failed", StatusCode::OK).await?;
    assert_eq!(
        failed["error"],
        json!({"message":"tool failed","stack":"fixture stack"})
    );
    for field in ["ownerId", "leaseExpiresAt", "expiresAt", "metadata"] {
        assert!(
            failed.get(field).is_none(),
            "undeclared response field {field}"
        );
    }
    let cancelled = get(&reopened, "/api/background-tasks/cancelled", StatusCode::OK).await?;
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["suspendedAt"], "2026-01-06T16:00:00.000Z");
    assert_eq!(
        cancelled["suspendPayload"],
        json!({"prompt":"stored history"})
    );
    let unscoped = get(&reopened, "/api/background-tasks/unscoped", StatusCode::OK).await?;
    assert_eq!(unscoped["result"], "42");
    for absent in ["args", "error", "startedAt", "resourceId", "threadId"] {
        assert!(
            unscoped.get(absent).is_none(),
            "nonexistent {absent} in {unscoped}"
        );
    }
    assert_eq!(
        get(
            &reopened,
            "/api/background-tasks/unknown",
            StatusCode::NOT_FOUND
        )
        .await?,
        json!({"error":MISSING})
    );
    Ok(())
}

#[tokio::test]
async fn background_task_reads_filters_order_dates_and_zero_based_pages_in_storage() -> TestResult {
    let (_db, reader, _serial) = fixture(TASK_ROWS).await?;
    let (_, router) = mounted_router(&reader, Some("yes"));
    let all = ["archived/task", "failed", "cancelled", "unscoped"];
    assert_list(&router, "", &all, 4).await?;
    assert_list(&router, "?page=2", &all, 4).await?;
    assert_list(&router, "?resourceId=", &all, 4).await?;
    assert_list(
        &router,
        "?resourceId=resource-a",
        &["archived/task", "failed"],
        2,
    )
    .await?;
    assert_list(&router, "?resourceId=resource-b", &["cancelled"], 1).await?;
    assert_list(&router, "?resourceId=local", &[], 0).await?;
    for (query, ids) in [
        ("?status=completed", &["archived/task", "unscoped"][..]),
        ("?agentId=agent-a", &["archived/task", "failed"]),
        ("?runId=run-b", &["failed", "unscoped"]),
        ("?threadId=thread-b", &["cancelled"]),
        ("?toolName=build", &["archived/task", "cancelled"]),
        ("?toolCallId=call-4", &["unscoped"]),
        (
            "?resourceId=resource-a&runId=run-b&toolName=test",
            &["failed"],
        ),
        ("?resourceId=resource-a&runId=run-b&toolName=build", &[]),
    ] {
        assert_list(&router, query, ids, i64::try_from(ids.len())?).await?;
    }
    assert_list(
        &router,
        "?dateFilterBy=completedAt&fromDate=2026-01-04&toDate=2026-01-06&orderBy=completedAt",
        &["failed", "archived/task"],
        2,
    )
    .await?;
    assert_list(&router, "?dateFilterBy=startedAt&fromDate=2026-01-03T02:00:00%2B02:00&toDate=2026-01-05&orderBy=startedAt&orderDirection=desc", &["archived/task","failed"], 2).await?;
    assert_list(
        &router,
        "?dateFilterBy=suspendedAt&fromDate=2026-01-06&orderBy=suspendedAt",
        &["cancelled"],
        1,
    )
    .await?;
    assert_list(
        &router,
        "?fromDate=2026-01-02&toDate=2026-01-04&orderDirection=desc",
        &["cancelled", "failed"],
        2,
    )
    .await?;
    assert_list(
        &router,
        "?toDate=2026-01-01T00:30:00Z",
        &["archived/task"],
        1,
    )
    .await?;
    assert_list(
        &router,
        "?orderBy=startedAt&orderDirection=desc",
        &["unscoped", "cancelled", "archived/task", "failed"],
        4,
    )
    .await?;
    assert_list(
        &router,
        "?page=0x1&perPage=2&orderDirection=desc",
        &["failed", "archived/task"],
        4,
    )
    .await?;
    assert_list(&router, "?page=3&perPage=2", &[], 4).await?;
    assert_list(&router, "?perPage=0&resourceId=resource-a", &[], 2).await?;
    let bad = get(&router, "/api/background-tasks?status=unknown&fromDate=nonsense&dateFilterBy=expiresAt&orderDirection=up&page=-1&perPage=1.5", StatusCode::BAD_REQUEST).await?;
    assert_eq!(bad["error"], "Invalid query parameters");
    let fields: Vec<_> = bad["issues"]
        .as_array()
        .expect("issues")
        .iter()
        .map(|issue| &issue["field"])
        .collect();
    assert_eq!(
        fields,
        [
            "status",
            "fromDate",
            "dateFilterBy",
            "orderDirection",
            "page",
            "perPage"
        ]
    );
    assert_eq!(
        get(
            &router,
            "/api/background-tasks?resourceId=resource-a&resourceId=resource-b",
            StatusCode::BAD_REQUEST
        )
        .await?,
        json!({"error":"Invalid query parameters","issues":[{"field":"resourceId","message":"Invalid input: expected string, received array"}]})
    );
    Ok(())
}

const TERMINAL_WORKFLOW_ROWS: &str = r#"
    INSERT INTO public.scarlett_workflow_snapshot
        (workflow_name, run_id, "resourceId", snapshot, "createdAt", "updatedAt")
    VALUES ('code-agent-input-processor', 'run-a', 'legacy-resource', '{"status":"running"}',
            '2026-01-01', '2026-01-02');
    INSERT INTO public.scarlett_workflow_runs
        (workflow_name, run_id, "resourceId", project_id, "threadId", status, header, "lastSeq",
         "startStateSeq", "stateShared", "stateSeq", "statePatchCount", "statePatchBytes",
         "runToken", "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
    VALUES
        ('code-agent-input-processor', 'run-a', 'resource-b', '11111111-1111-1111-1111-111111111111', 'thread-a', 'success',
         '{"status":"success","result":{"revision":"workflow-output"}}',
         2, 0, false, 0, 0, 0, 'token-a', '2026-01-01', '2026-01-05',
         '2026-01-01T00:00:00Z', '2026-01-05T00:00:00Z'),
        ('code-agent-output-processor', 'run-a', 'resource-a', '11111111-1111-1111-1111-111111111111', 'thread-b', 'failed',
         '{"status":"failed","error":{"message":"workflow failed"}}',
         0, 0, false, 0, 0, 0, 'token-b', '2026-01-02', '2026-01-04',
         '2026-01-02T00:00:00Z', '2026-01-04T00:00:00Z');
    INSERT INTO public.scarlett_workflow_run_entries (workflow_name, run_id, seq, kind, step_id, payload)
    VALUES
        ('code-agent-input-processor', 'run-a', 1, 'step', 'input', '{"phase":"input","messages":[]}'),
        ('code-agent-input-processor', 'run-a', 2, 'step', 'processor:task-state',
         '{"status":"success","output":{"revision":"workflow-output"}}');
"#;

#[tokio::test]
async fn background_task_reads_select_run_and_scope_from_task_rows_only() -> TestResult {
    let (db, reader, _serial) = fixture(TASK_ROWS).await?;
    db.apply(TERMINAL_WORKFLOW_ROWS).await?;
    let workflow_path = "/api/workflows/code-agent-input-processor/runs/run-a";
    let task_path = "/api/background-tasks/archived%2Ftask";
    let (_, router) = mounted_router(&reader, Some("yes"));
    assert_eq!(
        get(&router, workflow_path, StatusCode::INTERNAL_SERVER_ERROR).await?,
        json!({"error":"Error getting workflow run"})
    );
    let task_scope = "?runId=run-a&resourceId=resource-a&threadId=thread-a";
    assert_list(&router, task_scope, &["archived/task"], 1).await?;
    let task = get(&router, task_path, StatusCode::OK).await?;
    assert_eq!(task["runId"], "run-a");
    assert_eq!(task["resourceId"], "resource-a");
    assert_eq!(task["threadId"], "thread-a");
    assert_eq!(task["status"], "completed");
    assert_eq!(task["result"], json!({"revision":"abc"}));

    db.apply(
        "GRANT SELECT ON public.scarlett_workflow_snapshot, public.scarlett_workflow_runs,
              public.scarlett_workflow_run_entries TO task_http_reader;",
    )
    .await?;
    assert_eq!(
        get(&router, workflow_path, StatusCode::OK).await?,
        json!({
            "workflowName":"code-agent-input-processor", "runId":"run-a", "resourceId":"resource-b",
            "createdAt":"2026-01-01T00:00:00.000Z", "updatedAt":"2026-01-05T00:00:00.000Z",
            "status":"success", "result":{"revision":"workflow-output"},
            "payload":{"phase":"input","messages":[]},
            "steps":{"processor:task-state":{"status":"success","output":{"revision":"workflow-output"}}}
        })
    );
    for (query, ids, total) in [
        ("?runId=run-a&perPage=1&page=1", &["cancelled"][..], 2),
        (task_scope, &["archived/task"], 1),
        ("?runId=run-a&resourceId=legacy-resource", &[], 0),
        (
            "?runId=run-a&resourceId=resource-b&threadId=thread-b",
            &["cancelled"],
            1,
        ),
        (
            "?runId=run-a&resourceId=resource-b&threadId=thread-a",
            &[],
            0,
        ),
        (
            "?runId=run-a&resourceId=resource-a&threadId=thread-b",
            &[],
            0,
        ),
        ("?runId=run-b", &["failed", "unscoped"], 2),
        (
            "?runId=run-b&resourceId=resource-a&threadId=thread-a",
            &["failed"],
            1,
        ),
    ] {
        assert_list(&router, query, ids, total).await?;
    }
    assert_eq!(get(&router, task_path, StatusCode::OK).await?, task);
    Ok(())
}

#[tokio::test]
async fn background_task_reads_and_continuations_reject_foreign_projects() -> TestResult {
    let (_db, reader, _serial) = fixture(TASK_ROWS).await?;
    let (_, router) = mounted_router(&reader, Some("yes"));
    for (host, origin, path) in [
        ("outside.example", "http://localhost:4112", PATH),
        ("localhost:4112", "https://outside.example", PATH),
        (
            "localhost:4112",
            "https://outside.example",
            "/api/background-tasks/cancelled",
        ),
    ] {
        let response = routed(&router, Method::GET, path, host, origin, None).await?;
        assert_eq!(
            json_response(response, StatusCode::UNAUTHORIZED).await?,
            json!({"error":"Authentication required."})
        );
    }
    let path = "/api/background-tasks/cancelled";
    let before = get(&router, path, StatusCode::OK).await?;
    assert_eq!(before["resourceId"], "resource-b");
    assert_eq!(
        get(
            &router,
            "/api/background-tasks/cancelled?resourceId=resource-a",
            StatusCode::OK
        )
        .await?,
        before
    );
    let resume = request(
        &router,
        Method::POST,
        "/api/background-tasks/cancelled/resume",
        Some(r#"{"resumeData":{"answer":"ok"}}"#),
    )
    .await?;
    assert_eq!(resume.status(), StatusCode::NOT_FOUND);
    let response = request(
        &router,
        Method::GET,
        "/api/background-tasks/stream?resourceId=resource-b&taskId=cancelled",
        None,
    )
    .await?;
    let refusal = json_response(response, StatusCode::FORBIDDEN).await?;
    assert_eq!(refusal["error"], "Access denied: authenticated resourceId is empty");
    let response = request(
        &router,
        Method::GET,
        "/api/background-tasks/stream?taskId=cancelled",
        None,
    )
    .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(get(&router, path, StatusCode::OK).await?, before);
    let foreign = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri(path)
        .header(header::HOST, "localhost:4112")
        .header(header::ORIGIN, "http://localhost:4112")
        .header("x-scarlett-project", "22222222-2222-2222-2222-222222222222")
        .body(Body::empty())?;
    assert_eq!(router.clone().oneshot(foreign).await?.status(), StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn foreign_resume_preserves_a_suspended_task_across_reopen() -> TestResult {
    let (db, reader, _serial) = fixture(
        r#"
        INSERT INTO public.scarlett_background_tasks
            (id, tool_call_id, tool_name, agent_id, run_id, status, args, suspend_payload,
             retry_count, max_retries, timeout_ms, "createdAt", "suspendedAt")
        VALUES ('paused', 'call-1', 'build', 'agent-a', 'run-a', 'suspended', '{}',
                '{"prompt":"approve build"}', 1, 3, 7000, '2026-01-01', '2026-01-02');
    "#,
    )
    .await?;
    let (pool, router) = mounted_router(&Url::parse(&db.url())?, Some("yes"));
    let path = "/api/background-tasks/paused";
    let before = get(&router, path, StatusCode::OK).await?;
    assert_eq!(before["status"], "suspended");
    assert_eq!(before["suspendPayload"], json!({"prompt":"approve build"}));
    let foreign = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri("/api/background-tasks/paused/resume")
        .header(header::HOST, "localhost:4112")
        .header(header::ORIGIN, "http://localhost:4112")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-scarlett-project", "22222222-2222-2222-2222-222222222222")
        .body(Body::from(r#"{"resumeData":{"approve":true}}"#))?;
    let response = router.clone().oneshot(foreign).await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    pool.close().await;
    let (_, reopened) = mounted_router(&reader, Some("yes"));
    assert_eq!(get(&reopened, path, StatusCode::OK).await?, before);
    Ok(())
}

const BUDGET_ROWS: &str = r#"
    SET default_toast_compression = 'pglz';

    INSERT INTO public.scarlett_background_tasks
        (id, tool_call_id, tool_name, agent_id, run_id, status, args, retry_count,
         max_retries, timeout_ms, "createdAt", "createdAtZ", "startedAtZ", "completedAtZ", "suspendedAtZ", "leaseExpiresAtZ")
    SELECT 'small-' || lpad(n::text, 4, '0'), 'call', 'tiny', 'agent', 'run', 'completed', '{}',
           0, 1, 10, timestamp '2026-01-01' + n * interval '1 second', NULL, NULL, NULL, NULL, NULL
    FROM generate_series(1, 1001) AS n;

    INSERT INTO public.scarlett_background_tasks
        (id, tool_call_id, tool_name, agent_id, run_id, status, args, retry_count,
         max_retries, timeout_ms, "createdAt", "createdAtZ", "startedAtZ", "completedAtZ", "suspendedAtZ", "leaseExpiresAtZ")
    VALUES ('large', 'call', 'large', 'agent', 'run', 'completed', jsonb_build_object('text', repeat('x', 4194304)),
            0, 1, 10, '2026-01-01', NULL, NULL, NULL, NULL, NULL);

    INSERT INTO public.scarlett_background_tasks
        (id, tool_call_id, tool_name, agent_id, run_id, status, args, resource_id, retry_count,
         max_retries, timeout_ms, "createdAt", "createdAtZ")
    VALUES
        ('compressed', 'call', 'compressed', 'agent', 'run', 'completed', to_jsonb(repeat('x', 12000)),
         NULL, 0, 1, 10, '2026-01-01', NULL),
        ('small-text', 'call', 'compressed', 'agent', 'run', 'completed', '{}',
         repeat('s', 12000), 0, 1, 10, '2026-01-02', NULL),
        ('compress-bound', 'call', 'compressed', 'agent', 'run', 'completed',
         to_jsonb(repeat('x', 272000) || (SELECT string_agg(md5(n::text), '' ORDER BY n) FROM generate_series(1, 4000) AS n)),
         NULL, 0, 1, 10, '2026-01-03', NULL),
        ('wide-text', 'call', 'wide-text', 'agent', 'run', 'completed', '{}',
         repeat('x', 4200000), 0, 1, 10, '2026-01-01', NULL),
        ('wide-escaped', 'call', 'wide-escaped', 'agent', 'run', 'completed', '{}',
         repeat(chr(1), 750000), 0, 1, 10, '2026-01-01', NULL),
        ('wide-numbers', 'call', 'wide-numbers', 'agent', 'run', 'completed',
         ('[' || repeat('1e100000,', 42) || '1e100000]')::jsonb,
         NULL, 0, 1, 10, '2026-01-01', NULL);

    INSERT INTO public.scarlett_background_tasks
        (id, tool_call_id, tool_name, agent_id, run_id, status, args, retry_count,
         max_retries, timeout_ms, "createdAt", "createdAtZ")
    SELECT 'compressed-page-' || n::text, 'call', 'compressed-page', 'agent', 'run', 'completed',
           to_jsonb(repeat(' ', 2250000) || n::text), 0, 1, 10, '2026-01-01', NULL
    FROM generate_series(1, 2) AS n;

    DO $fixture$
    BEGIN
        IF EXISTS (SELECT 1 FROM pg_settings WHERE name = 'default_toast_compression' AND 'lz4' = ANY(enumvals)) THEN
            PERFORM set_config('default_toast_compression', 'lz4', true);
            INSERT INTO public.scarlett_background_tasks
                (id, tool_call_id, tool_name, agent_id, run_id, status, args, retry_count,
                 max_retries, timeout_ms, "createdAt", "createdAtZ")
            VALUES
                ('compressed-lz4', 'call', 'lz4', 'agent', 'run', 'completed', to_jsonb(repeat('z', 12000)),
                 0, 1, 10, '2026-01-01', NULL),
                ('large-lz4', 'call', 'lz4', 'agent', 'run', 'completed', to_jsonb(repeat('z', 4194304)),
                 0, 1, 10, '2026-01-02', NULL);
        END IF;
    END;
    $fixture$;
"#;

#[tokio::test]
async fn background_task_reads_refuse_over_budget_without_truncating_or_leaking_payloads()
-> TestResult {
    let (db, reader, _serial) = fixture(BUDGET_ROWS).await?;
    let inspection = PgPool::connect(&db.url()).await?;
    let (text_compressed, raw_text_bytes): (bool, i32) = sqlx::query_as(
        "SELECT pg_column_compression(resource_id) IS NOT NULL, octet_length(resource_id) \
         FROM public.scarlett_background_tasks WHERE id = 'wide-text'",
    )
    .fetch_one(&inspection)
    .await?;
    assert!(text_compressed && raw_text_bytes > 4 * 1024 * 1024);
    let (numeric_compressed, stored_bytes): (bool, i32) = sqlx::query_as(
        "SELECT pg_column_compression(args) IS NOT NULL, pg_column_size(args) \
         FROM public.scarlett_background_tasks WHERE id = 'wide-numbers'",
    )
    .fetch_one(&inspection)
    .await?;
    assert!(!numeric_compressed && stored_bytes < 4096);
    let (_, router) = mounted_router(&reader, Some("yes"));
    let error = json!({"error":"Background task response exceeds read budget"});
    for path in [
        "/api/background-tasks?toolName=tiny",
        "/api/background-tasks?toolName=tiny&perPage=1001",
        "/api/background-tasks?toolName=large&perPage=1",
        "/api/background-tasks/large",
        "/api/background-tasks/wide-text",
        "/api/background-tasks/wide-escaped",
        "/api/background-tasks/wide-numbers",
    ] {
        assert_eq!(
            get(&router, path, StatusCode::SERVICE_UNAVAILABLE).await?,
            error,
            "{path}"
        );
    }
    assert_list(
        &router,
        "?toolName=tiny&page=1&perPage=1000",
        &["small-1001"],
        1001,
    )
    .await?;
    assert_list(&router, "?toolName=large&perPage=0", &[], 1).await?;
    let row = get(&router, "/api/background-tasks/small-text", StatusCode::OK).await?;
    assert_eq!(row["resourceId"], "s".repeat(12000));
    Ok(())
}

#[tokio::test]
async fn background_task_reads_admit_compressed_jsonb_only_within_proven_budget() -> TestResult {
    let (db, reader, _serial) = fixture(BUDGET_ROWS).await?;
    let inspection = PgPool::connect(&db.url()).await?;
    let (_, router) = mounted_router(&reader, Some("yes"));
    let unavailable = json!({"error":"Background task response exceeds read budget"});
    let (codec, stored, raw): (String, i32, i32) = sqlx::query_as(
        "SELECT pg_column_compression(args), pg_column_size(args), octet_length(args::text) \
         FROM public.scarlett_background_tasks WHERE id = 'compress-bound'",
    )
    .fetch_one(&inspection)
    .await?;
    assert_eq!(codec, "pglz");
    assert!(stored > 4 * 1024 * 1024 / 91 && raw == 400_002);
    assert_eq!(
        get(
            &router,
            "/api/background-tasks/compress-bound",
            StatusCode::SERVICE_UNAVAILABLE
        )
        .await?,
        unavailable
    );
    assert_eq!(
        get(
            &router,
            "/api/background-tasks?toolName=compressed",
            StatusCode::SERVICE_UNAVAILABLE
        )
        .await?,
        unavailable
    );
    for index in [1, 2] {
        let task = get(
            &router,
            &format!("{PATH}/compressed-page-{index}"),
            StatusCode::OK,
        )
        .await?;
        assert_eq!(task["args"], index);
    }
    assert_eq!(
        get(
            &router,
            "/api/background-tasks?toolName=compressed-page",
            StatusCode::SERVICE_UNAVAILABLE
        )
        .await?,
        unavailable
    );

    for (method, id, character) in [("pglz", "compressed", "x"), ("lz4", "compressed-lz4", "z")] {
        let supported: bool = sqlx::query_scalar(
            "SELECT $1::text = ANY(enumvals) FROM pg_settings WHERE name = 'default_toast_compression'",
        ).bind(method).fetch_one(&inspection).await?;
        if !supported {
            continue;
        }
        let compression: String = sqlx::query_scalar(
            "SELECT pg_column_compression(args) FROM public.scarlett_background_tasks WHERE id = $1",
        )
        .bind(id)
        .fetch_one(&inspection)
        .await?;
        assert_eq!(compression, method);
        let expected = character.repeat(12000);
        let task = get(&router, &format!("{PATH}/{id}"), StatusCode::OK).await?;
        assert_eq!(task["args"], expected);
        let (tool, oversized_id) = if method == "pglz" {
            ("compressed", "large")
        } else {
            ("lz4", "large-lz4")
        };
        let page = get(
            &router,
            &format!("{PATH}?toolName={tool}&perPage=1"),
            StatusCode::OK,
        )
        .await?;
        assert_eq!(page["tasks"], json!([task]));
        let compression: String = sqlx::query_scalar(
            "SELECT pg_column_compression(args) FROM public.scarlett_background_tasks WHERE id = $1",
        )
        .bind(oversized_id)
        .fetch_one(&inspection)
        .await?;
        assert_eq!(compression, method);
        assert_eq!(
            get(
                &router,
                &format!("{PATH}/{oversized_id}"),
                StatusCode::SERVICE_UNAVAILABLE
            )
            .await?,
            unavailable
        );
    }
    Ok(())
}

#[tokio::test]
async fn background_task_reads_handle_extreme_dates_and_infinities() -> TestResult {
    let updates = r#"
        UPDATE public.scarlett_background_tasks SET
            "createdAtZ" = '270000-01-01T23:45:00.123456+02',
            "startedAtZ" = 'infinity', "completedAtZ" = '290000-01-01T00:00:00Z',
            "suspendedAtZ" = '-infinity', "leaseExpiresAt" = '-infinity',
            "expiresAt" = NULL, "expiresAtZ" = 'infinity'
        WHERE id = 'archived/task';
        UPDATE public.scarlett_background_tasks SET
            "startedAt" = '270000-01-15 12:00:00',
            "completedAtZ" = '1969-12-31 23:59:59.999999+00',
            "createdAt" = '-infinity', "expiresAt" = 'infinity', "expiresAtZ" = NULL
        WHERE id = 'failed';
    "#;
    let (_db, reader, _serial) = fixture(&[TASK_ROWS, updates].concat()).await?;
    let (_, router) = mounted_router(&reader, Some("yes"));
    let mirror = get(
        &router,
        "/api/background-tasks/archived%2Ftask",
        StatusCode::OK,
    )
    .await?;
    assert_eq!(mirror["createdAt"], "+270000-01-01T21:45:00.123Z");
    for field in ["startedAt", "completedAt", "suspendedAt"] {
        assert_eq!(mirror.get(field), Some(&Value::Null), "{field}");
    }
    for field in ["ownerId", "leaseExpiresAt", "expiresAt", "metadata"] {
        assert!(
            mirror.get(field).is_none(),
            "undeclared response field {field}"
        );
    }
    let older_data = get(&router, "/api/background-tasks/failed", StatusCode::OK).await?;
    let local_instant = Local
        .with_ymd_and_hms(2400, 1, 15, 12, 0, 0)
        .earliest()
        .expect("local reference instant")
        .with_timezone(&Utc)
        .to_rfc3339_opts(SecondsFormat::Millis, true)
        .replacen("2400", "+270000", 1);
    assert_eq!(older_data["startedAt"], local_instant);
    assert_eq!(older_data["completedAt"], "1969-12-31T23:59:59.999Z");
    assert_eq!(older_data.get("createdAt"), Some(&Value::Null));
    assert!(older_data.get("suspendedAt").is_none());
    for field in ["ownerId", "leaseExpiresAt", "expiresAt", "metadata"] {
        assert!(
            older_data.get(field).is_none(),
            "undeclared response field {field}"
        );
    }
    let page = get(
        &router,
        "/api/background-tasks?resourceId=resource-a",
        StatusCode::OK,
    )
    .await?;
    assert_eq!(page, json!({"tasks":[older_data, mirror],"total":2}));
    Ok(())
}

#[derive(serde::Deserialize)]
struct NestedTask<'a> {
    id: &'a str,
    #[serde(borrow)]
    args: &'a RawValue,
    #[serde(borrow)]
    result: &'a RawValue,
    #[serde(borrow)]
    error: Option<&'a RawValue>,
    #[serde(rename = "suspendPayload", borrow)]
    suspend_payload: &'a RawValue,
}

fn assert_nested_task(task: &NestedTask<'_>) {
    assert_eq!(task.id, "unscoped");
    assert_eq!(
        task.args.get(),
        format!("{}7{}", "[".repeat(180), "]".repeat(180))
    );
    assert_eq!(
        task.result.get(),
        format!("{}9{}", "[".repeat(190), "]".repeat(190))
    );
    assert!(task.error.is_none());
    assert_eq!(task.suspend_payload.get(), "null");
}

#[tokio::test]
async fn background_task_reads_preserve_deep_raw_and_once_reparsed_json() -> TestResult {
    #[derive(serde::Deserialize)]
    struct NestedPage<'a> {
        #[serde(borrow)]
        tasks: Vec<NestedTask<'a>>,
        total: i64,
    }
    let updates = r#"
        UPDATE public.scarlett_background_tasks SET
            args = (repeat('[', 180) || '7' || repeat(']', 180))::jsonb,
            result = to_jsonb(repeat('[', 190) || '9' || repeat(']', 190)),
            suspend_payload = to_jsonb('null'::text)
        WHERE id = 'unscoped';
    "#;
    let (_db, reader, _serial) = fixture(&[TASK_ROWS, updates].concat()).await?;
    let (_, router) = mounted_router(&reader, Some("yes"));
    let response = request(&router, Method::GET, "/api/background-tasks/unscoped", None).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 65536).await?;
    assert_nested_task(&serde_json::from_slice(&body)?);
    let response = request(
        &router,
        Method::GET,
        "/api/background-tasks?toolCallId=call-4",
        None,
    )
    .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 65536).await?;
    let page: NestedPage<'_> = serde_json::from_slice(&body)?;
    assert_eq!(page.total, 1);
    assert_eq!(page.tasks.len(), 1);
    assert_nested_task(&page.tasks[0]);
    Ok(())
}

#[tokio::test]
async fn background_task_reads_end_blocked_query_and_recover() -> TestResult {
    let (db, reader, _serial) = fixture(TASK_ROWS).await?;
    let writer = PgPool::connect(&db.url()).await?;
    sqlx::query("ALTER ROLE task_http_reader SET statement_timeout = 0")
        .execute(&writer)
        .await?;
    let (_, router) = mounted_router(&reader, Some("yes"));
    assert_list(&router, "?perPage=1", &["archived/task"], 4).await?;
    let mut tx = writer.begin().await?;
    sqlx::query("LOCK TABLE public.scarlett_background_tasks IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    let start = Instant::now();
    let response = timeout(
        Duration::from_millis(4_850),
        request(&router, Method::GET, PATH, None),
    )
    .await??;
    assert_eq!(
        json_response(response, StatusCode::GATEWAY_TIMEOUT).await?,
        json!({"error":"Background task read timed out"})
    );
    assert!(start.elapsed() >= Duration::from_millis(3_500));
    tx.rollback().await?;
    assert_list(&router, "?perPage=1", &["archived/task"], 4).await?;
    Ok(())
}
