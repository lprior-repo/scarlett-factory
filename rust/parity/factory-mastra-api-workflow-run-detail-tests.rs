use std::{error::Error, sync::Arc};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use mastra_pg::{
    workflow_append::{WorkflowAppendRequest, append_workflow_run_entries},
    workflow_legacy_snapshot::{PersistWorkflowSnapshot, persist_workflow_snapshot},
    workflow_run_checkpoints::{WorkflowRunCheckpointRequest, write_workflow_run_checkpoint},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

const TEMPLATE: &str = "agent-builder-template";
const PROCESSOR: &str = "code-agent-input-processor";
const BUILDER_RUNS: &str = "/api/agent-builder/merge-template/runs";
const GENERIC_RUNS: &str = "/api/workflows/code-agent-input-processor/runs";

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

async fn mounted() -> TestResult<(ReplayDb, PgPool, Router)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    let (_stop, stopped) = watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(pool.clone(), stopped);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    );
    Ok((db, pool, router))
}

async fn get(router: &Router, path: &str, status: StatusCode) -> TestResult<Value> {
    let request = Request::builder()
        .uri(path)
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .header("x-resource-id", "spoofed-resource")
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    let actual = response.status();
    let body = to_bytes(response.into_body(), 65_536).await?;
    assert_eq!(actual, status, "{path}: {}", String::from_utf8_lossy(&body));
    Ok(serde_json::from_slice(&body)?)
}

async fn checkpoint(
    pool: &PgPool,
    workflow: &str,
    run: &str,
    state: Option<&Value>,
    state_base: Option<&Value>,
) -> TestResult<i32> {
    let header = json!({
        "status":"suspended",
        "timestamp":9,
        "result":{"resultFrom":"journal"},
        "error":null,
        "activeStepsPath":{"build":[0]},
        "serializedStepGraph":[],
        "suspendedPaths":{"build":[0]},
        "value":{"state":"stale header"},
        "context":{"extra":{"status":"failed"}}
    });
    let steps = Map::from_iter([
        ("input".into(), json!({"prompt":"make a flow"})),
        ("__state".into(), json!({"internal":true})),
        ("build".into(), json!({"status":"running","output":{"from":"step","__state":"user data"},"__state":{"private":1},"__stateDelta":[],"metadata":{"nestedRunId":"do-not-emit","label":"kept"}})),
    ]);
    let written = write_workflow_run_checkpoint(pool, WorkflowRunCheckpointRequest {
        workflow_name: workflow,
        run_id: run,
        resource_id: Some("journal-owner"),
        thread_id: None,
        header: &header,
        steps: &steps,
        state,
        state_base,
        state_patch: None,
        expected_status: None,
        fence: None,
    }).await?.ok_or("checkpoint not written")?;
    Ok(written.last_seq)
}

async fn append_changes(pool: &PgPool, workflow: &str, run: &str) -> TestResult {
    let step_patches = Map::from_iter([("build".into(), json!([
        {"op":"set","path":["status"],"value":"success"},
        {"op":"set","path":["output","answer"],"value":42}
    ]))]);
    let state_patch = json!([
        {"op":"delete","path":["obsolete"]},
        {"op":"set","path":["journal"],"value":true}
    ]);
    append_workflow_run_entries(pool, WorkflowAppendRequest {
        workflow_name: workflow,
        run_id: run,
        header: None,
        steps: &Map::new(),
        step_patches: &step_patches,
        state: None,
        state_patch: Some(&state_patch),
        request_context: None,
        start_state_seq: None,
        expected_status: None,
        fence: None,
    }).await?.ok_or("patches not written")?;
    Ok(())
}

async fn set_journal_times(pool: &PgPool, workflow: &str, run: &str) -> TestResult {
    sqlx::query(r#"
        UPDATE public.mastra_workflow_runs SET "createdAt"='2026-01-01 00:00:00.000400',
            "createdAtZ"='2024-04-03 02:01:00.123456Z', "updatedAtZ"='2024-06-07 08:09:10.654321Z'
        WHERE workflow_name=$1 AND run_id=$2
    "#).bind(workflow).bind(run).execute(pool).await?;
    Ok(())
}

fn expected_journal(workflow: &str, run: &str) -> Value {
    json!({
        "runId":run, "workflowName":workflow, "resourceId":"journal-owner",
        "createdAt":"2024-04-03T02:01:00.123Z", "updatedAt":"2024-06-07T08:09:10.654Z",
        "status":"suspended", "initialState":{"base":"as of reference","journal":true},
        "result":{"resultFrom":"journal"}, "error":null,
        "payload":{"prompt":"make a flow"},
        "steps":{"build":{"status":"success","output":{"from":"step","answer":42,"__state":"user data"},"metadata":{"label":"kept"}}},
        "activeStepsPath":{"build":[0]}, "serializedStepGraph":[], "suspendedPaths":{"build":[0]}
    })
}

async fn journal_fixture(pool: &PgPool, workflow: &str, run: &str) -> TestResult {
    let parent = format!("base-for-{run}");
    let seq = checkpoint(pool, "state-source", &parent, Some(&json!({"base":"as of reference", "obsolete":1})), None).await?;
    let reference = json!({"workflowName":"state-source","runId":parent,"seq":seq});
    checkpoint(pool, workflow, run, None, Some(&reference)).await?;
    checkpoint(pool, "state-source", &parent, Some(&json!({"base":"latest but not referenced"})), None).await?;
    append_changes(pool, workflow, run).await?;
    set_journal_times(pool, workflow, run).await
}

#[tokio::test]
async fn journal_only_list_clickthrough_materializes_exact_detail_on_both_routes() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    for (list, workflow, run) in [(BUILDER_RUNS, TEMPLATE, "builder-v2"), (GENERIC_RUNS, PROCESSOR, "generic-v2")] {
        journal_fixture(&pool, workflow, run).await?;
        let summary = get(&router, &format!("{list}?summary=true"), StatusCode::OK).await?;
        assert_eq!(summary["total"], 1);
        assert_eq!(summary["runs"][0]["runId"], run);
        let id = summary["runs"][0]["runId"].as_str().ok_or("missing listed runId")?;
        assert_eq!(get(&router, &format!("{list}/{id}"), StatusCode::OK).await?, expected_journal(workflow, run));
    }
    assert_eq!(get(&router, "/api/agent-builder/workflow-builder/runs/builder-v2", StatusCode::NOT_FOUND).await?, json!({"error":"Workflow run not found"}));
    assert_eq!(get(&router, "/api/workflows/code-agent-output-processor/runs/generic-v2", StatusCode::NOT_FOUND).await?, json!({"error":"Workflow run not found"}));
    journal_fixture(&pool, "workflow-builder", "builder-v2").await?;
    assert_eq!(get(&router, "/api/agent-builder/workflow-builder/runs/builder-v2", StatusCode::OK).await?, expected_journal("workflow-builder", "builder-v2"));
    assert_eq!(get(&router, "/api/agent-builder/merge-template/runs/builder-v2", StatusCode::OK).await?, expected_journal(TEMPLATE, "builder-v2"));
    checkpoint(&pool, "not-registered", "builder-v2", Some(&json!({"irrelevant":true})), None).await?;
    assert_eq!(get(&router, "/api/agent-builder/not-registered/runs/builder-v2", StatusCode::BAD_REQUEST).await?, json!({"error":"Invalid agent-builder action: not-registered"}));
    assert_eq!(get(&router, "/api/workflows/not-registered/runs/builder-v2", StatusCode::NOT_FOUND).await?, json!({"error":"Workflow not found"}));
    Ok(())
}

#[tokio::test]
async fn detail_decodes_fields_before_scope_lookup_and_projects_exact_keys() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    for (list, workflow, run) in [(BUILDER_RUNS, TEMPLATE, "r/1"), (GENERIC_RUNS, PROCESSOR, "r/2")] {
        journal_fixture(&pool, workflow, run).await?;
        let id = run.replace('/', "%2F");
        let path = format!("{list}/{id}");
        let full = expected_journal(workflow, run);
        assert_eq!(get(&router, &format!("{path}?fields="), StatusCode::OK).await?, full);
        let mut filtered = full.as_object().ok_or("expected object")?.clone();
        for key in ["error", "steps", "serializedStepGraph", "suspendedPaths", "activeStepsPath"] {
            filtered.shift_remove(key);
        }
        let body = get(&router, &format!("{path}?f%69elds=%20result%2C%EF%BB%BFpayload%20%2Cresult"), StatusCode::OK).await?;
        assert_eq!(body, Value::Object(filtered));
        let mut selected_steps = full.as_object().ok_or("expected object")?.clone();
        for key in ["error", "result", "payload", "serializedStepGraph", "suspendedPaths", "activeStepsPath"] {
            selected_steps.shift_remove(key);
        }
        assert_eq!(get(&router, &format!("{path}?fields=+steps+"), StatusCode::OK).await?, Value::Object(selected_steps));
        let invalid = format!("{list}/not-present");
        for (query, issue) in [
            ("fields=result&f%69elds=steps", "Invalid input: expected string, received array"),
            ("fields=made-up", super::FIELD_ISSUE),
            ("fields=steps%2C", super::FIELD_ISSUE),
            ("fields=%20", super::FIELD_ISSUE),
        ] {
            assert_eq!(get(&router, &format!("{invalid}?{query}"), StatusCode::BAD_REQUEST).await?, json!({
                "error":"Invalid query parameters","issues":[{"field":"fields","message":issue}]
            }));
        }
    }
    Ok(())
}

async fn seed_legacy(pool: &PgPool, workflow: &str, run: &str, stamp: &str) -> TestResult {
    let written = persist_workflow_snapshot(pool, "public", PersistWorkflowSnapshot {
        workflow_name: workflow,
        run_id: run,
        resource_id: Some("legacy-owner"),
        snapshot: &json!({"status":"success","value":{"legacy":true},"context":{"input":{"from":"legacy"}},"result":"legacy-won"}),
        created_at: Some("2035-01-01T00:00:00Z"),
        updated_at: Some("2035-01-02T00:00:00Z"),
        expected_status: None,
    }, None).await?;
    assert!(written);
    sqlx::query(r#"UPDATE public.mastra_workflow_snapshot SET "createdAt"=$3::text::timestamp WHERE workflow_name=$1 AND run_id=$2"#)
        .bind(workflow).bind(run).bind(stamp).execute(pool).await?;
    Ok(())
}

fn expected_legacy(workflow: &str, run: &str) -> Value {
    json!({
        "runId":run,"workflowName":workflow,"resourceId":"legacy-owner",
        "createdAt":"2035-01-01T00:00:00.000Z","updatedAt":"2035-01-02T00:00:00.000Z",
        "status":"success","initialState":{"legacy":true},"payload":{"from":"legacy"},
        "result":"legacy-won","steps":{}
    })
}

#[tokio::test]
async fn detail_chooses_newer_raw_timestamp_and_prefers_legacy_on_equal_raw_time() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    for (list, workflow) in [(BUILDER_RUNS, TEMPLATE), (GENERIC_RUNS, PROCESSOR)] {
        for (run, stamp, journal_wins) in [
            ("journal-wins", "2026-01-01 00:00:00.000200", true),
            ("legacy-wins", "2026-01-01 00:00:00.000600", false),
            ("tie", "2026-01-01 00:00:00.000400", false),
        ] {
            journal_fixture(&pool, workflow, run).await?;
            seed_legacy(&pool, workflow, run, stamp).await?;
            let expected = if journal_wins { expected_journal(workflow, run) } else { expected_legacy(workflow, run) };
            assert_eq!(get(&router, &format!("{list}/{run}"), StatusCode::OK).await?, expected);
        }
        seed_legacy(&pool, workflow, "v1-only", "2026-01-01 00:00:00").await?;
        assert_eq!(get(&router, &format!("{list}/v1-only"), StatusCode::OK).await?, expected_legacy(workflow, "v1-only"));
    }
    Ok(())
}

#[tokio::test]
async fn workflow_run_counts_resolve_cross_store_rows_once_using_effective_status() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    let empty_workflow = "code-agent-output-processor";
    seed_legacy(&pool, PROCESSOR, "counts-v1-running", "2026-01-01 00:00:00").await?;
    sqlx::query("UPDATE public.mastra_workflow_snapshot SET snapshot=jsonb_set(snapshot, '{status}', '\"running\"'::jsonb) WHERE workflow_name=$1 AND run_id='counts-v1-running'")
        .bind(PROCESSOR)
        .execute(&pool)
        .await?;

    checkpoint(&pool, PROCESSOR, "counts-v2-running", None, None).await?;
    sqlx::query("UPDATE public.mastra_workflow_runs SET status='running', header=jsonb_set(header, '{status}', '\"failed\"'::jsonb) WHERE workflow_name=$1 AND run_id='counts-v2-running'")
        .bind(PROCESSOR)
        .execute(&pool)
        .await?;

    seed_legacy(&pool, PROCESSOR, "counts-shadow", "2026-01-01 00:00:00").await?;
    sqlx::query("UPDATE public.mastra_workflow_snapshot SET snapshot=jsonb_set(snapshot, '{status}', '\"running\"'::jsonb) WHERE workflow_name=$1 AND run_id='counts-shadow'")
        .bind(PROCESSOR)
        .execute(&pool)
        .await?;
    checkpoint(&pool, PROCESSOR, "counts-shadow", None, None).await?;
    sqlx::query("UPDATE public.mastra_workflow_runs SET status='failed', \"createdAt\"='2026-01-02 00:00:00' WHERE workflow_name=$1 AND run_id='counts-shadow'")
        .bind(PROCESSOR)
        .execute(&pool)
        .await?;

    seed_legacy(&pool, PROCESSOR, "counts-tie", "2026-01-03 00:00:00").await?;
    sqlx::query("UPDATE public.mastra_workflow_snapshot SET snapshot=jsonb_set(snapshot, '{status}', '\"running\"'::jsonb) WHERE workflow_name=$1 AND run_id='counts-tie'")
        .bind(PROCESSOR)
        .execute(&pool)
        .await?;
    checkpoint(&pool, PROCESSOR, "counts-tie", None, None).await?;
    sqlx::query("UPDATE public.mastra_workflow_runs SET status='failed', \"createdAt\"='2026-01-03 00:00:00' WHERE workflow_name=$1 AND run_id='counts-tie'")
        .bind(PROCESSOR)
        .execute(&pool)
        .await?;

    checkpoint(&pool, PROCESSOR, "counts-v2-suspended", None, None).await?;
    sqlx::query("INSERT INTO public.mastra_workflow_snapshot (workflow_name, run_id, snapshot, \"createdAt\", \"updatedAt\") VALUES ('not-registered', 'ignored', '{\"status\":\"running\"}', now(), now())")
        .execute(&pool)
        .await?;

    let counts = get(&router, "/api/workflows/run-counts", StatusCode::OK).await?;
    assert_eq!(counts[PROCESSOR], json!({"running":2,"suspended":1}));
    assert_eq!(counts[empty_workflow], json!({"running":0,"suspended":0}));
    Ok(())
}

#[tokio::test]
async fn oversized_winning_snapshot_is_not_replaced_by_other_origin() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    journal_fixture(&pool, TEMPLATE, "large").await?;
    seed_legacy(&pool, TEMPLATE, "large", "2026-01-01 00:00:00.000200").await?;
    sqlx::query(r#"UPDATE public.mastra_workflow_runs SET header=header || jsonb_build_object('x', repeat('x', 8388609)) WHERE workflow_name=$1 AND run_id='large'"#).bind(TEMPLATE).execute(&pool).await?;
    let path = format!("{BUILDER_RUNS}/large?fields=result");
    assert_eq!(get(&router, &path, StatusCode::SERVICE_UNAVAILABLE).await?, json!({"error":"Workflow run detail exceeds the read budget"}));
    sqlx::query(r#"UPDATE public.mastra_workflow_snapshot SET "createdAt"='2026-01-01 00:00:00.000600' WHERE workflow_name=$1 AND run_id='large'"#).bind(TEMPLATE).execute(&pool).await?;
    assert_eq!(get(&router, &format!("{BUILDER_RUNS}/large"), StatusCode::OK).await?, expected_legacy(TEMPLATE, "large"));
    Ok(())
}
