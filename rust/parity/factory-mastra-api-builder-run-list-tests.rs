use super::{BUILDER_ACTION, TEMPLATE_ACTION, TEMPLATE_WORKFLOW, mounted_router, request};
use axum::{Router, body::{Body, to_bytes}, http::{Method, Request, StatusCode}};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{error::Error, process::Command};
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;
const TEMPLATE_PATH: &str = "/api/agent-builder/merge-template/runs";

async fn seed_dual_origin(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(r#"
        INSERT INTO public.mastra_workflow_snapshot
            (workflow_name, run_id, "resourceId", snapshot, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
        SELECT 'agent-builder-template', run, resource, snapshot::jsonb, stamp::timestamp,
            stamp::timestamp + interval '1 second', NULL, NULL
        FROM (VALUES
            ('new-v1', 'other', '{"status":"running","timestamp":51,"extra":"v1"}', '2023-11-14 22:14:00'),
            ('shared', 'selected', '{"status":"running","timestamp":41,"context":{"v1":true},"parentWorkflow":{"workflowId":"parent-flow","runId":"parent"}}', '2023-11-14 22:13:20'),
            ('scalar', NULL, '"not-json"', '2023-11-14 22:12:00')) AS s(run,resource,snapshot,stamp);
        INSERT INTO public.mastra_workflow_runs
            (workflow_name, run_id, "resourceId", status, header, "lastSeq", "startStateSeq", "stateShared",
             "stateSeq", "statePatchCount", "statePatchBytes", "runToken", "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
        SELECT workflow, run, resource, status, header::jsonb, seq, 0, true, seq, 0, 0, 'fixture',
            stamp::timestamp, stamp::timestamp + interval '1 second', display::timestamptz, NULL
        FROM (VALUES
            ('agent-builder-template', 'shared', 'selected', 'running', '{"status":"running","timestamp":42,"parentWorkflow":{"workflowId":"parent-flow","runId":"parent"},"value":{"stale":true},"context":{"stale":true}}', 9, '2023-11-14 22:13:20.000400', '2021-01-01 00:00:00Z'),
            ('agent-builder-template', 'other-status', 'selected', 'failed', '{"status":"running","timestamp":43}', 0, '2023-11-14 22:13:19', NULL),
            ('agent-builder-template', 'zzz-tied-resource', 'other', 'running', '{"status":"running","timestamp":44}', 0, '2023-11-14 22:13:20', NULL),
            ('workflow-builder', 'foreign', 'selected', 'running', '{"status":"running","timestamp":55}', 0, '2023-11-14 22:15:00', NULL),
            ('code-agent-input-processor', 'generic', 'selected', 'running', '{"status":"running","timestamp":56}', 0, '2023-11-14 22:15:00', NULL),
            ('parent-flow', 'parent', NULL, 'running', '{"status":"running"}', 3, '2023-11-14 22:09:00', NULL)
        ) AS r(workflow,run,resource,status,header,seq,stamp,display);
        INSERT INTO public.mastra_workflow_run_entries (workflow_name, run_id, seq, kind, step_id, payload, first_seq)
        SELECT workflow, run, seq, kind, step, payload::jsonb, first_seq FROM (VALUES
            ('parent-flow', 'parent', 1, 'state', NULL, '{"base":"as-of","remove":1,"count":1}', NULL),
            ('parent-flow', 'parent', 2, 'state-draft', NULL, '{"on":{"seq":1},"ops":[{"op":"set","path":["draftBase"],"value":true}]}', NULL),
            ('parent-flow', 'parent', 3, 'state', NULL, '{"base":"too late"}', NULL),
            ('agent-builder-template', 'shared', 1, 'state-base', NULL, '{"workflowName":"parent-flow","runId":"parent","seq":2,"draft":true}', NULL),
            ('agent-builder-template', 'shared', 2, 'step', 'input', '{"status":"success","output":{"from":"input"}}', NULL),
            ('agent-builder-template', 'shared', 3, 'step', 'build', '{"status":"failed","output":"obsolete"}', NULL),
            ('agent-builder-template', 'shared', 4, 'step-patch', 'build', '[{"op":"set","path":["obsoletePatch"],"value":true}]', NULL),
            ('agent-builder-template', 'shared', 5, 'step', 'build', '{"status":"running","output":{"keep":"latest"}}', 3),
            ('agent-builder-template', 'shared', 6, 'step-patch', 'build', '[{"op":"set","path":["status"],"value":"success"},{"op":"set","path":["output","answer"],"value":42}]', NULL),
            ('agent-builder-template', 'shared', 7, 'state-patch', NULL, '[{"op":"set","path":["count"],"value":2},{"op":"delete","path":["remove"]}]', NULL),
            ('agent-builder-template', 'shared', 8, 'state-draft', NULL, '{"state":{"uncommitted":true}}', NULL),
            ('agent-builder-template', 'shared', 9, 'step', 'absent', NULL, NULL)
        ) AS e(workflow,run,seq,kind,step,payload,first_seq);
    "#).execute(pool).await?;
    Ok(())
}

async fn get(router: &Router, path: &str) -> TestResult<Value> {
    let (status, body) = request(router, Method::GET, path, None).await?;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    Ok(body)
}

fn runs_list(body: &Value) -> TestResult<Vec<(&str, Option<u64>)>> {
    body["runs"].as_array().ok_or("missing runs array")?.iter().map(|run| {
        Ok((run["runId"].as_str().ok_or("missing runId")?, run["storageVersion"].as_u64()))
    }).collect()
}

#[tokio::test]
async fn runs_list_merges_before_paging_and_orders_by_raw_created_at() -> TestResult {
    if running_in_zone("runs_list_merges_before_paging_and_orders_by_raw_created_at", "UTC")? {
        return Ok(());
    }
    let (db, router) = mounted_router().await?;
    let pool = PgPool::connect(&db.url()).await?;
    seed_dual_origin(&pool).await?;
    let first = get(&router, &format!("{TEMPLATE_PATH}?summary=true&page=0&perPage=2")).await?;
    assert_eq!(first["total"], 6);
    assert_eq!(runs_list(&first)?, [("new-v1", None), ("shared", Some(2))]);
    assert_eq!(first["runs"][1], json!({
        "workflowName":TEMPLATE_WORKFLOW,"runId":"shared","resourceId":"selected",
        "snapshot":{"status":"running","timestamp":42},"createdAt":"2021-01-01T00:00:00.000Z",
        "updatedAt":"2023-11-14T22:13:21.000Z","storageVersion":2
    }));
    let second = get(&router, &format!("{TEMPLATE_PATH}?summary=true&perPage=0x2&limit=1&offset=3")).await?;
    assert_eq!(second["total"], 6);
    assert_eq!(runs_list(&second)?, [("shared", None), ("zzz-tied-resource", Some(2))]);
    assert_eq!(second["runs"][0]["snapshot"], json!({"status":"running","timestamp":41}));
    assert_eq!(second["runs"][0]["createdAt"], "2023-11-14T22:13:20.000Z");
    let empty = get(&router, &format!("{TEMPLATE_PATH}?summary=true&page=3&perPage=2")).await?;
    assert_eq!(empty, json!({"runs":[],"total":6}));
    let whole = get(&router, &format!("{TEMPLATE_PATH}?summary=true&limit=1&resourceId=")).await?;
    assert_eq!(whole["total"], 6);
    assert_eq!(runs_list(&whole)?, [
        ("new-v1", None), ("shared", Some(2)), ("shared", None),
        ("zzz-tied-resource", Some(2)), ("other-status", Some(2)), ("scalar", None),
    ]);
    assert_eq!(whole["runs"][5]["snapshot"], json!({}));
    assert_eq!(whole["runs"][5].get("resourceId"), Some(&Value::Null));
    let left = get(&router, &format!("{TEMPLATE_PATH}?summary=true&page=0&perPage=3")).await?;
    let right = get(&router, &format!("{TEMPLATE_PATH}?summary=true&page=1&perPage=3")).await?;
    assert_eq!(runs_list(&left)?, [("new-v1", None), ("shared", Some(2)), ("shared", None)]);
    assert_eq!(runs_list(&right)?, [("zzz-tied-resource", Some(2)), ("other-status", Some(2)), ("scalar", None)]);
    let builder = get(&router, &format!("/api/agent-builder/{BUILDER_ACTION}/runs?summary=true")).await?;
    assert_eq!(runs_list(&builder)?, [("foreign", Some(2))]);
    Ok(())
}

#[tokio::test]
async fn runs_list_composes_filters_and_compares_untruncated_dates() -> TestResult {
    if running_in_zone("runs_list_composes_filters_and_compares_untruncated_dates", "UTC")? {
        return Ok(());
    }
    let (db, router) = mounted_router().await?;
    let pool = PgPool::connect(&db.url()).await?;
    seed_dual_origin(&pool).await?;
    let filtered = format!("{TEMPLATE_PATH}?summary=true&status=running&resourceId=selected&fromDate=Nov%2014%202023%20GMT");
    let request = Request::builder().method(Method::GET).uri(&filtered)
        .header("host", "localhost").header("origin", "http://localhost")
        .header("x-resource-id", "other").body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await?)?;
    assert_eq!(body["total"], 2);
    assert_eq!(runs_list(&body)?, [("shared", Some(2)), ("shared", None)]);
    let exact = get(&router, &format!("{filtered}&toDate=2023-11-14T22:13:20.000900Z")).await?;
    assert_eq!(exact["total"], 1);
    assert_eq!(runs_list(&exact)?, [("shared", None)]);
    let above = get(&router, &format!("{TEMPLATE_PATH}?fromDate=2023-11-14T22:13:20.000900Z&status=running&resourceId=selected&summary=true")).await?;
    assert_eq!(above["total"], 2);
    assert_eq!(runs_list(&above)?, [("shared", Some(2)), ("shared", None)]);
    let generic = get(&router, "/api/workflows/code-agent-input-processor/runs?summary=true&status=running").await?;
    assert_eq!(runs_list(&generic)?, [("generic", Some(2))]);
    Ok(())
}

#[tokio::test]
async fn runs_list_materializes_v2_journal_and_state_base_without_touching_v1() -> TestResult {
    let (db, router) = mounted_router().await?;
    let pool = PgPool::connect(&db.url()).await?;
    seed_dual_origin(&pool).await?;
    let body = get(&router, &format!("{TEMPLATE_PATH}?resourceId=selected&status=running&summary=false")).await?;
    assert_eq!(runs_list(&body)?, [("shared", Some(2)), ("shared", None)]);
    assert_eq!(body["total"], 2);
    assert_eq!(body["runs"][0]["snapshot"], json!({
        "status":"running", "timestamp":42, "parentWorkflow":{"workflowId":"parent-flow","runId":"parent"},
        "context":{"input":{"status":"success","output":{"from":"input"}},
            "build":{"status":"success","output":{"keep":"latest","answer":42}}},
        "value":{"base":"as-of","draftBase":true,"count":2}
    }));
    assert_eq!(body["runs"][1]["snapshot"], json!({"status":"running","timestamp":41,
        "context":{"v1":true},"parentWorkflow":{"workflowId":"parent-flow","runId":"parent"}}));
    let mut tx = pool.begin().await?;
    sqlx::raw_sql(r#"
        INSERT INTO public.mastra_workflow_run_entries (workflow_name, run_id, seq, kind, payload)
        VALUES ('agent-builder-template', 'shared', 10, 'state-patch', '[{"op":"set","path":["count"],"value":3}]');
        UPDATE public.mastra_workflow_runs
        SET "lastSeq" = 10, "stateSeq" = 10, status = 'success',
            header = header || '{"status":"success","timestamp":45}'::jsonb
        WHERE workflow_name = 'agent-builder-template' AND run_id = 'shared';
    "#).execute(&mut *tx).await?;
    tx.commit().await?;
    let success = format!("{TEMPLATE_PATH}?resourceId=selected&status=success");
    let summary = get(&router, &format!("{success}&summary=true")).await?;
    assert_eq!(runs_list(&summary)?, [("shared", Some(2))]);
    assert_eq!(summary["runs"][0]["snapshot"], json!({"status":"success","timestamp":45}));
    let current = get(&router, &success).await?;
    assert_eq!(runs_list(&current)?, [("shared", Some(2))]);
    assert_eq!(current["runs"][0]["snapshot"]["value"], json!({"base":"as-of","draftBase":true,"count":3}));
    let v1 = get(&router, &format!("{TEMPLATE_PATH}?resourceId=selected&status=running")).await?;
    assert_eq!(runs_list(&v1)?, [("shared", None)]);
    assert_eq!(v1["runs"][0]["snapshot"], body["runs"][1]["snapshot"]);
    Ok(())
}

#[tokio::test]
async fn runs_list_invalid_queries_fail_before_unknown_action() -> TestResult {
    let (_db, router) = mounted_router().await?;
    let (status, body) = request(&router, Method::GET,
        "/api/agent-builder/no-such-action/runs?summary=true&summary=false&fromDate=bleh&limit=1.5&page=-1&resourceId=x&resourceId=y", None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, json!({"error":"Invalid query parameters","issues":[
        {"field":"page","message":"Too small: expected number to be >=0"},
        {"field":"limit","message":"Invalid input: expected int, received number"},
        {"field":"fromDate","message":"Invalid input: expected date, received Date"},
        {"field":"resourceId","message":"Invalid input: expected string, received array"},
        {"field":"summary","message":"Invalid input: expected boolean, received array"}
    ]}));
    let (status, body) = request(&router, Method::GET, "/api/agent-builder/no-such-action/runs?limit=", None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, json!({"error":"Invalid agent-builder action: no-such-action"}));
    let (status, body) = request(&router, Method::GET, &format!("{TEMPLATE_PATH}?summary%5Bmode%5D=true&status=unknown"), None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, json!({"error":"Invalid query parameters","issues":[
        {"field":"status","message":"Invalid option: expected one of \"running\"|\"waiting\"|\"suspended\"|\"success\"|\"failed\"|\"canceled\"|\"pending\"|\"bailed\"|\"tripwire\"|\"paused\"|\"skipped\""},
        {"field":"summary","message":"Invalid input: expected boolean, received string"}
    ]}));
    for (query, message) in [
        ("perPage=", "perPage must be a positive integer"),
        ("page=9007199254740991&perPage=2", "Workflow run page offset exceeds the safe integer range"),
    ] {
        let (status, body) = request(&router, Method::GET, &format!("{TEMPLATE_PATH}?{query}"), None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body, json!({"error":message}));
    }
    let (status, body) = request(&router, Method::GET, &format!("{TEMPLATE_PATH}?ignored={}", "x".repeat(16_384)), None).await?;
    assert_eq!(status, StatusCode::URI_TOO_LONG);
    assert_eq!(body, json!({"error":"Workflow run list query is too large"}));
    Ok(())
}

#[tokio::test]
async fn runs_list_reads_legacy_text_and_missing_optional_v1_columns() -> TestResult {
    if running_in_zone("runs_list_reads_legacy_text_and_missing_optional_v1_columns", "UTC")? {
        return Ok(());
    }
    let (db, router) = mounted_router().await?;
    let pool = PgPool::connect(&db.url()).await?;
    seed_dual_origin(&pool).await?;
    sqlx::raw_sql(r#"
        DELETE FROM public.mastra_workflow_snapshot;
        DROP INDEX public.mastra_workflow_snapshot_name_status_createdat_idx,
            public.mastra_workflow_snapshot_threadid_idx;
        ALTER TABLE public.mastra_workflow_snapshot
            DROP COLUMN "resourceId", DROP COLUMN "createdAtZ", DROP COLUMN "updatedAtZ",
            ALTER COLUMN snapshot TYPE text USING snapshot::text;
        INSERT INTO public.mastra_workflow_snapshot
            (workflow_name, run_id, snapshot, "createdAt", "updatedAt") VALUES
            ('agent-builder-template', 'legacy', '{"status":"running","timestamp":99,"context":{"legacy":true}}',
             '1969-12-31 23:59:59.999600', '1970-01-01');
    "#).execute(&pool).await?;
    let summary = get(&router, &format!("{TEMPLATE_PATH}?summary=true&resourceId=selected&status=running&toDate=1970-01-01")).await?;
    assert_eq!(summary, json!({"total":1,"runs":[{
        "workflowName":TEMPLATE_WORKFLOW,"runId":"legacy","resourceId":null,
        "snapshot":{"status":"running","timestamp":99},
        "createdAt":"1969-12-31T23:59:59.999Z","updatedAt":"1970-01-01T00:00:00.000Z"
    }]}));
    let full = get(&router, &format!("{TEMPLATE_PATH}?toDate=1970-01-01")).await?;
    assert_eq!(full["runs"][0]["snapshot"], json!({"status":"running","timestamp":99,"context":{"legacy":true}}));
    let (status, extreme) = request(&router, Method::GET, &format!("{TEMPLATE_PATH}?summary=true&toDate=-271821-04-20T00:00:00Z"), None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(extreme, json!({"error":"Error getting workflow runs"}));
    sqlx::query(r#"
        INSERT INTO public.mastra_workflow_snapshot (workflow_name, run_id, snapshot, "createdAt", "updatedAt")
        SELECT $1, 'extra-' || id, 'invalid JSON', '2020-01-01', '2020-01-01'
        FROM generate_series(1, 497) AS id
    "#).bind(TEMPLATE_WORKFLOW).execute(&pool).await?;
    let (status, body) = request(&router, Method::GET, &format!("{TEMPLATE_PATH}?summary=true"), None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body, json!({"error":"Workflow run list exceeds the read budget"}));
    Ok(())
}

fn running_in_zone(test: &str, zone: &str) -> TestResult<bool> {
    if std::env::var("TZ").as_deref() == Ok(zone) {
        return Ok(false);
    }
    let (_, module) = module_path!().split_once("::").ok_or("missing probe module")?;
    let name = format!("{module}::{test}");
    let output = Command::new(std::env::current_exe()?).args(["--exact", &name])
        .env("TZ", zone).output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && stdout.contains("1 passed"), "{stdout}\n{}", String::from_utf8_lossy(&output.stderr));
    Ok(true)
}

#[tokio::test]
async fn runs_list_uses_process_timezone_for_raw_timestamps() -> TestResult {
    if running_in_zone("runs_list_uses_process_timezone_for_raw_timestamps", "America/New_York")? {
        return Ok(());
    }
    let (db, router) = mounted_router().await?;
    let pool = PgPool::connect(&db.url()).await?;
    seed_dual_origin(&pool).await?;
    sqlx::raw_sql(r#"
        UPDATE public.mastra_workflow_snapshot SET "resourceId" = 'zone',
            "createdAt" = '2023-11-14 18:00:00', "updatedAt" = '2023-11-14 18:05:00'
        WHERE workflow_name = 'agent-builder-template' AND run_id = 'shared';
        UPDATE public.mastra_workflow_snapshot SET "resourceId" = 'zone', "createdAt" = '2023-11-14 17:00:00'
        WHERE workflow_name = 'agent-builder-template' AND run_id = 'new-v1';
        UPDATE public.mastra_workflow_runs SET "resourceId" = 'zone',
            "createdAt" = '2023-11-14 18:03:00', "updatedAt" = '2023-11-14 18:06:00'
        WHERE workflow_name = 'agent-builder-template' AND run_id = 'shared';
    "#).execute(&pool).await?;
    let query = format!("{TEMPLATE_PATH}?summary=true&resourceId=zone&fromDate=2023-11-14T22:13:20Z&toDate=2023-11-14T23:15:00Z");
    let body = get(&router, &query).await?;
    assert_eq!(body["total"], 2);
    assert_eq!(runs_list(&body)?, [("shared", Some(2)), ("shared", None)]);
    assert_eq!(body["runs"][0]["createdAt"], "2021-01-01T00:00:00.000Z");
    assert_eq!(body["runs"][0]["updatedAt"], "2023-11-14T23:06:00.000Z");
    assert_eq!(body["runs"][1]["createdAt"], "2023-11-14T23:00:00.000Z");
    assert_eq!(body["runs"][1]["updatedAt"], "2023-11-14T23:05:00.000Z");
    Ok(())
}

#[tokio::test]
async fn runs_list_rejects_oversize_results_and_journals_without_successful_truncation() -> TestResult {
    let (db, router) = mounted_router().await?;
    let pool = PgPool::connect(&db.url()).await?;
    seed_dual_origin(&pool).await?;
    sqlx::query(r#"
        INSERT INTO public.mastra_workflow_snapshot (workflow_name, run_id, snapshot, "createdAt", "updatedAt")
        SELECT 'agent-builder-template', 'extra-' || id, '{"status":"pending"}'::jsonb, '2020-01-01', '2020-01-01'
        FROM generate_series(1, 495) AS id
    "#).execute(&pool).await?;
    let (status, body) = request(&router, Method::GET, &format!("{TEMPLATE_PATH}?summary=true"), None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body, json!({"error":"Workflow run list exceeds the read budget"}));
    let paged = get(&router, &format!("{TEMPLATE_PATH}?summary=true&perPage=1&page=0")).await?;
    assert_eq!(paged["total"], 501);
    assert_eq!(runs_list(&paged)?, [("new-v1", None)]);
    sqlx::query(r#"UPDATE public.mastra_workflow_run_entries SET payload = jsonb_build_object('status', 'success', 'output', repeat('x', 8388608))
        WHERE workflow_name = $1 AND run_id = 'shared' AND seq = 2"#)
        .bind(TEMPLATE_WORKFLOW).execute(&pool).await?;
    let filtered = format!("{TEMPLATE_PATH}?resourceId=selected&status=running");
    let (status, body) = request(&router, Method::GET, &filtered, None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body, json!({"error":"Workflow run list exceeds the read budget"}));
    let summary = get(&router, &format!("{filtered}&summary=true")).await?;
    assert_eq!(summary["total"], 2);
    assert_eq!(runs_list(&summary)?, [("shared", Some(2)), ("shared", None)]);
    sqlx::query(r#"UPDATE public.mastra_workflow_snapshot
        SET snapshot = snapshot || jsonb_build_object('context', repeat('x', 8388608))
        WHERE workflow_name = $1 AND run_id = 'shared'"#)
        .bind(TEMPLATE_WORKFLOW).execute(&pool).await?;
    let (status, body) = request(&router, Method::GET, &format!("{filtered}&page=1&perPage=1"), None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body, json!({"error":"Workflow run list exceeds the read budget"}));
    let summary = get(&router, &format!("{filtered}&summary=true&page=1&perPage=1")).await?;
    assert_eq!(summary["total"], 2);
    assert_eq!(runs_list(&summary)?, [("shared", None)]);
    Ok(())
}

#[tokio::test]
async fn runs_list_scope_and_storage_failures_are_not_reported_as_v1_only() -> TestResult {
    let (db, router) = mounted_router().await?;
    let pool = PgPool::connect(&db.url()).await?;
    seed_dual_origin(&pool).await?;
    let (status, created) = request(&router, Method::POST, &format!("/api/agent-builder/{TEMPLATE_ACTION}/create-run"),
        Some(json!({"runId":"newly-created","resourceId":"created-resource"}))).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["runId"], "newly-created");
    let new = get(&router, &format!("{TEMPLATE_PATH}?resourceId=created-resource")).await?;
    assert_eq!(runs_list(&new)?, [("newly-created", None)]);
    assert_eq!(new["runs"][0]["snapshot"]["status"], "pending");
    sqlx::query("DROP TABLE public.mastra_workflow_run_entries").execute(&pool).await?;
    let first = get(&router, &format!("{TEMPLATE_PATH}?page=0&perPage=1")).await?;
    assert_eq!(first["total"], 7);
    assert_eq!(runs_list(&first)?, [("newly-created", None)]);
    let (status, body) = request(&router, Method::GET, TEMPLATE_PATH, None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body, json!({"error":"Error getting workflow runs"}));
    let summary = get(&router, &format!("{TEMPLATE_PATH}?summary=true&resourceId=selected&status=running")).await?;
    assert_eq!(runs_list(&summary)?, [("shared", Some(2)), ("shared", None)]);
    sqlx::query("DROP TABLE public.mastra_workflow_runs").execute(&pool).await?;
    let (status, body) = request(&router, Method::GET, &format!("{TEMPLATE_PATH}?summary=true"), None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body, json!({"error":"Error getting workflow runs"}));
    Ok(())
}
