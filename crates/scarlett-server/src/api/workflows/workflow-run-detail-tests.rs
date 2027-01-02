use std::{error::Error, num::NonZeroU32};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_runtime::pg::{
    workflow_history_import::{
        WorkflowHistoryImportPage, import_workflow_history_v1_page,
    },
    workflow_run_checkpoints::{WorkflowRunCheckpointRequest, write_workflow_run_checkpoint},
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

const TEMPLATE: &str = "agent-builder-template";
const PROCESSOR: &str = "code-agent-input-processor";
const BUILDER_RUNS: &str = "/api/agent-builder/merge-template/runs";
const GENERIC_RUNS: &str = "/api/workflows/code-agent-input-processor/runs";
const PROJECT: &str = "11111111-1111-1111-1111-111111111111";
const OTHER_PROJECT: &str = "22222222-2222-2222-2222-222222222222";

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

async fn mounted() -> TestResult<(ReplayDb, PgPool, Router)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name) VALUES ($1::text::uuid, 'local', 'test', $1) ON CONFLICT (id) DO NOTHING",
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name) VALUES ($1::text::uuid, 'local', 'test', $1) ON CONFLICT (id) DO NOTHING",
    )
    .bind(OTHER_PROJECT)
    .execute(&pool)
    .await?;
    let router = crate::units::test_app(storage);
    Ok((db, pool, router))
}

async fn get(router: &Router, path: &str, status: StatusCode) -> TestResult<Value> {
    get_as(router, path, status, PROJECT).await
}

async fn get_as(
    router: &Router,
    path: &str,
    status: StatusCode,
    project: &str,
) -> TestResult<Value> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .uri(path)
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .header("x-scarlett-project", project)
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
    checkpoint_as(pool, workflow, run, state, state_base, PROJECT).await
}

async fn checkpoint_as(
    pool: &PgPool,
    workflow: &str,
    run: &str,
    state: Option<&Value>,
    state_base: Option<&Value>,
    project: &str,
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
        (
            "build".into(),
            json!({"status":"running","output":{"from":"step","__state":"user data"},"__state":{"private":1},"__stateDelta":[],"metadata":{"nestedRunId":"do-not-emit","label":"kept"}}),
        ),
    ]);
    let written = write_workflow_run_checkpoint(
        pool,
        WorkflowRunCheckpointRequest {
            workflow_name: workflow,
            run_id: run,
            resource_id: Some("journal-owner"),
            project_id: Some(project),
            thread_id: None,
            header: &header,
            steps: &steps,
            state,
            state_base,
            state_patch: None,
            expected_status: None,
            fence: None,
        },
    )
    .await?
    .ok_or("checkpoint not written")?;
    Ok(written.last_seq)
}

async fn append_changes(pool: &PgPool, workflow: &str, run: &str) -> TestResult {
    let step_patches = Map::from_iter([(
        "build".into(),
        json!([
            {"op":"set","path":["status"],"value":"success"},
            {"op":"set","path":["output","answer"],"value":42}
        ]),
    )]);
    let state_patch = json!([
        {"op":"delete","path":["obsolete"]},
        {"op":"set","path":["journal"],"value":true}
    ]);
    sqlx::query(
        r#"
        WITH run AS (
            UPDATE public.scarlett_workflow_runs SET "lastSeq" = "lastSeq" + 2,
                "statePatchCount" = "statePatchCount" + 1,
                "statePatchBytes" = "statePatchBytes" + octet_length($4::jsonb::text)
            WHERE workflow_name = $1 AND run_id = $2 RETURNING "lastSeq"
        )
        INSERT INTO public.scarlett_workflow_run_entries (workflow_name, run_id, seq, kind, step_id, payload)
        SELECT $1, $2, run."lastSeq" - 1, 'step-patch', 'build', $3::jsonb FROM run
        UNION ALL SELECT $1, $2, run."lastSeq", 'state-patch', NULL, $4::jsonb FROM run
    "#,
    )
    .bind(workflow)
    .bind(run)
    .bind(sqlx::types::Json(&step_patches["build"]))
    .bind(sqlx::types::Json(&state_patch))
    .execute(pool)
    .await?;
    Ok(())
}

async fn set_journal_times(pool: &PgPool, workflow: &str, run: &str) -> TestResult {
    sqlx::query(
        r#"
        UPDATE public.scarlett_workflow_runs SET "createdAt"='2026-01-01 00:00:00.000400',
            "createdAtZ"='2024-04-03 02:01:00.123456Z', "updatedAtZ"='2024-06-07 08:09:10.654321Z'
        WHERE workflow_name=$1 AND run_id=$2
    "#,
    )
    .bind(workflow)
    .bind(run)
    .execute(pool)
    .await?;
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
    let seq = checkpoint(
        pool,
        "state-source",
        &parent,
        Some(&json!({"base":"as of reference", "obsolete":1})),
        None,
    )
    .await?;
    let reference = json!({"workflowName":"state-source","runId":parent,"seq":seq});
    checkpoint(pool, workflow, run, None, Some(&reference)).await?;
    checkpoint(
        pool,
        "state-source",
        &parent,
        Some(&json!({"base":"latest but not referenced"})),
        None,
    )
    .await?;
    append_changes(pool, workflow, run).await?;
    set_journal_times(pool, workflow, run).await
}

async fn complete_fixture_run(pool: &PgPool, workflow: &str, run: &str) -> TestResult {
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status='success', header=jsonb_set(header, '{status}', '\"success\"'::jsonb) WHERE workflow_name=$1 AND run_id=$2")
        .bind(workflow).bind(run).execute(pool).await?;
    Ok(())
}

fn expected_completed_journal(workflow: &str, run: &str) -> Value {
    let mut expected = expected_journal(workflow, run);
    expected["status"] = json!("success");
    expected
}

async fn unshared_journal_fixture(pool: &PgPool, workflow: &str, run: &str) -> TestResult {
    let state = json!({"base":"as of reference", "obsolete":1});
    checkpoint(pool, workflow, run, Some(&state), None).await?;
    append_changes(pool, workflow, run).await?;
    set_journal_times(pool, workflow, run).await
}

#[tokio::test]
async fn journal_only_list_clickthrough_materializes_exact_detail_on_both_routes() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    for (list, workflow, run) in [
        (BUILDER_RUNS, TEMPLATE, "builder-v2"),
        (GENERIC_RUNS, PROCESSOR, "generic-v2"),
    ] {
        journal_fixture(&pool, workflow, run).await?;
        let summary = get(&router, &format!("{list}?summary=true"), StatusCode::OK).await?;
        assert_eq!(summary["total"], 1);
        assert_eq!(summary["runs"][0]["runId"], run);
        let id = summary["runs"][0]["runId"]
            .as_str()
            .ok_or("missing listed runId")?;
        assert_eq!(
            get(&router, &format!("{list}/{id}"), StatusCode::OK).await?,
            expected_journal(workflow, run)
        );
        let full = get(&router, list, StatusCode::OK).await?;
        assert_eq!(full["total"], 1);
        assert_eq!(full["runs"][0]["runId"], run);
        let snapshot = &full["runs"][0]["snapshot"];
        assert_eq!(snapshot["context"]["build"]["output"]["answer"], 42);
        assert!(snapshot.get("__scarlettNativeProcessor").is_none());
    }
    assert_eq!(
        get(
            &router,
            "/api/agent-builder/workflow-builder/runs/builder-v2",
            StatusCode::NOT_FOUND
        )
        .await?,
        json!({"error":"Workflow run not found"})
    );
    assert_eq!(
        get(
            &router,
            "/api/workflows/code-agent-output-processor/runs/generic-v2",
            StatusCode::NOT_FOUND
        )
        .await?,
        json!({"error":"Workflow run not found"})
    );
    journal_fixture(&pool, "workflow-builder", "builder-v2").await?;
    assert_eq!(
        get(
            &router,
            "/api/agent-builder/workflow-builder/runs/builder-v2",
            StatusCode::OK
        )
        .await?,
        expected_journal("workflow-builder", "builder-v2")
    );
    assert_eq!(
        get(
            &router,
            "/api/agent-builder/merge-template/runs/builder-v2",
            StatusCode::OK
        )
        .await?,
        expected_journal(TEMPLATE, "builder-v2")
    );
    checkpoint(
        &pool,
        "not-registered",
        "builder-v2",
        Some(&json!({"irrelevant":true})),
        None,
    )
    .await?;
    assert_eq!(
        get(
            &router,
            "/api/agent-builder/not-registered/runs/builder-v2",
            StatusCode::BAD_REQUEST
        )
        .await?,
        json!({"error":"Invalid agent-builder action: not-registered"})
    );
    assert_eq!(
        get(
            &router,
            "/api/workflows/not-registered/runs/builder-v2",
            StatusCode::NOT_FOUND
        )
        .await?,
        json!({"error":"Workflow not found"})
    );
    Ok(())
}

#[tokio::test]
async fn detail_decodes_fields_before_scope_lookup_and_projects_exact_keys() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    for (list, workflow, run) in [
        (BUILDER_RUNS, TEMPLATE, "r/1"),
        (GENERIC_RUNS, PROCESSOR, "r/2"),
    ] {
        journal_fixture(&pool, workflow, run).await?;
        let id = run.replace('/', "%2F");
        let path = format!("{list}/{id}");
        let full = expected_journal(workflow, run);
        assert_eq!(
            get(&router, &format!("{path}?fields="), StatusCode::OK).await?,
            full
        );
        let mut filtered = full.as_object().ok_or("expected object")?.clone();
        for key in [
            "error",
            "steps",
            "serializedStepGraph",
            "suspendedPaths",
            "activeStepsPath",
        ] {
            filtered.shift_remove(key);
        }
        let body = get(
            &router,
            &format!("{path}?f%69elds=%20result%2C%EF%BB%BFpayload%20%2Cresult"),
            StatusCode::OK,
        )
        .await?;
        assert_eq!(body, Value::Object(filtered));
        let mut selected_steps = full.as_object().ok_or("expected object")?.clone();
        for key in [
            "error",
            "result",
            "payload",
            "serializedStepGraph",
            "suspendedPaths",
            "activeStepsPath",
        ] {
            selected_steps.shift_remove(key);
        }
        assert_eq!(
            get(&router, &format!("{path}?fields=+steps+"), StatusCode::OK).await?,
            Value::Object(selected_steps)
        );
        let invalid = format!("{list}/not-present");
        for (query, issue) in [
            (
                "fields=result&f%69elds=steps",
                "Invalid input: expected string, received array",
            ),
            ("fields=made-up", super::FIELD_ISSUE),
            ("fields=steps%2C", super::FIELD_ISSUE),
            ("fields=%20", super::FIELD_ISSUE),
        ] {
            assert_eq!(
                get(
                    &router,
                    &format!("{invalid}?{query}"),
                    StatusCode::BAD_REQUEST
                )
                .await?,
                json!({
                    "error":"Invalid query parameters","issues":[{"field":"fields","message":issue}]
                })
            );
        }
    }
    Ok(())
}

async fn older_source(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS public.scarlett_workflow_snapshot (
            workflow_name text NOT NULL, run_id text NOT NULL, "resourceId" text,
            snapshot jsonb NOT NULL, "createdAt" timestamp NOT NULL, "updatedAt" timestamp NOT NULL,
            "createdAtZ" timestamptz, "updatedAtZ" timestamptz,
            PRIMARY KEY (workflow_name, run_id)
        )
    "#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_older(pool: &PgPool, workflow: &str, run: &str, stamp: &str) -> TestResult {
    sqlx::query(
        r#"
        INSERT INTO public.scarlett_workflow_snapshot (workflow_name, run_id, "resourceId", snapshot,
            "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
        VALUES ($1, $2, 'legacy-owner', $3, $4::text::timestamp,
            '2035-01-02', '2035-01-01T00:00:00Z', '2035-01-02T00:00:00Z')
    "#,
    )
    .bind(workflow)
    .bind(run)
    .bind(json!({
        "status":"success", "value":{"legacy":true}, "result":"legacy-won",
        "__scarlettNativeProcessor":true,
        "context":{
            "input":{"from":"legacy"},
            "build":{"status":"success","output":"imported step","__state":{"private":1}}
        }
    }))
    .bind(stamp)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"
        INSERT INTO public.factory_run_bindings
            (id, org_id, factory_project_id, work_item_id, role, thread_id, resource_id,
             session_id, branch, status, created_at)
        VALUES (md5($1 || ':' || $2)::uuid, 'local', $3, 'legacy', 'legacy', '',
                'legacy-owner', '', 'legacy', 'active', now())
        ON CONFLICT (id) DO NOTHING
        "#,
    )
    .bind(workflow)
    .bind(run)
    .bind(PROJECT)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn workflow_run_counts_resolve_cross_store_rows_once_using_effective_status() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    older_source(&pool).await?;

    seed_older(
        &pool,
        PROCESSOR,
        "counts-v1-suspended",
        "2026-01-01 00:00:00",
    )
    .await?;
    sqlx::query("UPDATE public.scarlett_workflow_snapshot SET snapshot=jsonb_set(snapshot, '{status}', '\"suspended\"'::jsonb) WHERE workflow_name=$1 AND run_id='counts-v1-suspended'")
        .bind(PROCESSOR).execute(&pool).await?;

    checkpoint(&pool, PROCESSOR, "counts-v2-running", None, None).await?;
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running', header=jsonb_set(header, '{status}', '\"failed\"'::jsonb) WHERE workflow_name=$1 AND run_id='counts-v2-running'")
        .bind(PROCESSOR).execute(&pool).await?;

    seed_older(&pool, PROCESSOR, "counts-shadow", "2026-01-01 00:00:00").await?;
    sqlx::query("UPDATE public.scarlett_workflow_snapshot SET snapshot=jsonb_set(snapshot, '{status}', '\"suspended\"'::jsonb) WHERE workflow_name=$1 AND run_id='counts-shadow'")
        .bind(PROCESSOR).execute(&pool).await?;
    checkpoint(&pool, PROCESSOR, "counts-shadow", None, None).await?;
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status='failed', \"createdAt\"='2026-01-02 00:00:00' WHERE workflow_name=$1 AND run_id='counts-shadow'")
        .bind(PROCESSOR).execute(&pool).await?;

    checkpoint(&pool, PROCESSOR, "counts-tie", None, None).await?;
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status='failed', \"createdAt\"='2026-01-03 00:00:00' WHERE workflow_name=$1 AND run_id='counts-tie'")
        .bind(PROCESSOR).execute(&pool).await?;
    seed_older(&pool, PROCESSOR, "counts-tie", "2026-01-03 00:00:00").await?;

    checkpoint(&pool, PROCESSOR, "counts-v2-suspended", None, None).await?;

    let before = get(&router, "/api/workflows/run-counts", StatusCode::OK).await?;
    assert_eq!(before[PROCESSOR], json!({"running":1,"suspended":1}));
    let page_size = NonZeroU32::new(8).ok_or("invalid import page size")?;
    import_workflow_history_v1_page(&pool, page_size).await?;
    assert_eq!(
        import_workflow_history_v1_page(&pool, page_size).await?,
        WorkflowHistoryImportPage::Complete
    );
    let counts = get(&router, "/api/workflows/run-counts", StatusCode::OK).await?;
    assert_eq!(counts[PROCESSOR], json!({"running":1,"suspended":2}));
    assert_eq!(
        counts["code-agent-output-processor"],
        json!({"running":0,"suspended":0})
    );
    Ok(())
}

#[tokio::test]
async fn workflow_list_and_run_counts_work_with_read_only_connections() -> TestResult {
    let (db, _pool, _router) = mounted().await?;
    let options = db
        .url()
        .parse::<sqlx::postgres::PgConnectOptions>()?
        .options([("default_transaction_read_only", "on")]);
    let read_only = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_lazy_with(options);
    let mut storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    storage.pool = read_only.clone();
    let router = crate::units::test_app(storage);

    get(&router, "/api/workflows?partial=true", StatusCode::OK).await?;
    get(&router, "/api/workflows/run-counts", StatusCode::OK).await?;
    read_only.close().await;
    Ok(())
}

fn expected_older(workflow: &str, run: &str) -> Value {
    json!({
        "runId":run,"workflowName":workflow,"resourceId":"legacy-owner",
        "createdAt":"2035-01-01T00:00:00.000Z","updatedAt":"2035-01-02T00:00:00.000Z",
        "status":"success","initialState":{"legacy":true},"payload":{"from":"legacy"},
        "result":"legacy-won","steps":{"build":{"status":"success","output":"imported step"}}
    })
}

#[tokio::test]
async fn detail_arbitrates_overlap_by_raw_timestamp_only_at_startup_import() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    older_source(&pool).await?;
    let routes = [(BUILDER_RUNS, TEMPLATE), (GENERIC_RUNS, PROCESSOR)];
    let overlaps = [
        ("journal-wins", "2026-01-01 00:00:00.000200", true),
        ("legacy-wins", "2026-01-01 00:00:00.000600", false),
        ("tie", "2026-01-01 00:00:00.000400", false),
    ];
    for (list, workflow) in routes {
        for (run, stamp, _) in overlaps {
            unshared_journal_fixture(&pool, workflow, run).await?;
            complete_fixture_run(&pool, workflow, run).await?;
            seed_older(&pool, workflow, run, stamp).await?;
            assert_eq!(
                get(&router, &format!("{list}/{run}"), StatusCode::OK).await?,
                expected_completed_journal(workflow, run)
            );
        }
        seed_older(&pool, workflow, "legacy-only", "2026-01-01 00:00:00").await?;
        assert_eq!(
            get(
                &router,
                &format!("{list}/legacy-only"),
                StatusCode::NOT_FOUND
            )
            .await?,
            json!({"error":"Workflow run not found"})
        );
    }
    let page_size = NonZeroU32::new(4).ok_or("invalid import page size")?;
    assert_eq!(
        import_workflow_history_v1_page(&pool, page_size).await?,
        WorkflowHistoryImportPage::Progress { retired: page_size }
    );
    assert_eq!(
        import_workflow_history_v1_page(&pool, page_size).await?,
        WorkflowHistoryImportPage::Progress { retired: page_size }
    );
    assert_eq!(
        import_workflow_history_v1_page(&pool, page_size).await?,
        WorkflowHistoryImportPage::Complete
    );
    let remaining: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.scarlett_workflow_snapshot")
            .fetch_one(&pool)
            .await?;
    assert_eq!(remaining, 0);
    for (list, workflow) in routes {
        for (run, _, journal_wins) in overlaps {
            let expected = if journal_wins {
                expected_completed_journal(workflow, run)
            } else {
                expected_older(workflow, run)
            };
            assert_eq!(
                get(&router, &format!("{list}/{run}"), StatusCode::OK).await?,
                expected
            );
        }
        assert_eq!(
            get(&router, &format!("{list}/legacy-only"), StatusCode::OK).await?,
            expected_older(workflow, "legacy-only")
        );
        let summary = get(&router, &format!("{list}?summary=true"), StatusCode::OK).await?;
        assert_eq!(summary["total"], 4, "{list}");
        let mut ids = summary["runs"]
            .as_array()
            .ok_or("missing runs")?
            .iter()
            .map(|entry| {
                assert_eq!(entry["storageVersion"], 2, "{entry}");
                entry["runId"].as_str().ok_or("missing runId")
            })
            .collect::<Result<Vec<_>, _>>()?;
        ids.sort_unstable();
        assert_eq!(ids, ["journal-wins", "legacy-only", "legacy-wins", "tie"]);
        let full = get(&router, list, StatusCode::OK).await?;
        let imported = full["runs"]
            .as_array()
            .ok_or("missing runs")?
            .iter()
            .find(|entry| entry["runId"] == "legacy-wins")
            .ok_or("missing imported run")?;
        assert_eq!(
            imported["snapshot"],
            json!({
                "status":"success", "value":{"legacy":true}, "result":"legacy-won",
                "context":{
                    "input":{"from":"legacy"},
                    "build":{"status":"success","output":"imported step","__state":{"private":1}}
                }
            })
        );
    }
    Ok(())
}

#[tokio::test]
async fn startup_import_refuses_to_replace_referenced_history() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    older_source(&pool).await?;
    journal_fixture(&pool, TEMPLATE, "dependent").await?;
    complete_fixture_run(&pool, TEMPLATE, "dependent").await?;
    seed_older(&pool, TEMPLATE, "dependent", "2026-01-01 00:00:00.000600").await?;
    seed_older(&pool, TEMPLATE, "before-dependent", "2026-01-01 00:00:00").await?;
    let page_size = NonZeroU32::new(2).ok_or("invalid import page size")?;
    assert_eq!(
        import_workflow_history_v1_page(&pool, page_size).await?,
        WorkflowHistoryImportPage::Progress { retired: NonZeroU32::MIN }
    );
    assert_eq!(
        get(&router, &format!("{BUILDER_RUNS}/dependent"), StatusCode::OK).await?,
        expected_completed_journal(TEMPLATE, "dependent")
    );
    let retained: Vec<String> = sqlx::query_scalar(
        "SELECT run_id FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1",
    )
    .bind(TEMPLATE)
    .fetch_all(&pool)
    .await?;
    assert_eq!(retained, ["dependent"]);
    let skipped: String = sqlx::query_scalar(
        "SELECT skip_reason FROM public.scarlett_workflow_v1_retired WHERE workflow_name=$1 AND run_id='dependent' AND NOT source_retired",
    )
    .bind(TEMPLATE)
    .fetch_one(&pool)
    .await?;
    assert_eq!(skipped, "shared native state");
    assert_eq!(
        get(&router, &format!("{BUILDER_RUNS}/before-dependent"), StatusCode::OK).await?,
        expected_older(TEMPLATE, "before-dependent")
    );
    Ok(())
}

#[tokio::test]
async fn detail_rejects_oversized_checkpoint_even_with_an_unimported_older_match() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    older_source(&pool).await?;
    journal_fixture(&pool, TEMPLATE, "large").await?;
    seed_older(&pool, TEMPLATE, "large", "2026-01-01 00:00:00.000600").await?;
    let path = format!("{BUILDER_RUNS}/large");
    sqlx::query(r#"UPDATE public.scarlett_workflow_runs SET header=header || jsonb_build_object('x', repeat('x', 8388609)) WHERE workflow_name=$1 AND run_id='large'"#).bind(TEMPLATE).execute(&pool).await?;
    assert_eq!(
        get(
            &router,
            &format!("{path}?fields=result"),
            StatusCode::SERVICE_UNAVAILABLE
        )
        .await?,
        json!({"error":"Workflow run detail exceeds the read budget"})
    );
    sqlx::query("UPDATE public.scarlett_workflow_runs SET header=header - 'x' WHERE workflow_name=$1 AND run_id='large'")
        .bind(TEMPLATE).execute(&pool).await?;
    assert_eq!(
        get(&router, &path, StatusCode::OK).await?,
        expected_journal(TEMPLATE, "large")
    );
    sqlx::query("DROP TABLE public.scarlett_workflow_run_entries")
        .execute(&pool)
        .await?;
    assert_eq!(
        get(&router, &path, StatusCode::INTERNAL_SERVER_ERROR).await?,
        json!({"error":"Error getting agent builder action run"})
    );
    Ok(())
}

#[tokio::test]
async fn detail_run_in_other_project_returns_not_found() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    checkpoint_as(
        &pool,
        TEMPLATE,
        "run-other-project",
        None,
        None,
        OTHER_PROJECT,
    )
    .await?;
    checkpoint_as(
        &pool,
        PROCESSOR,
        "run-other-project-generic",
        None,
        None,
        OTHER_PROJECT,
    )
    .await?;
    let path = format!("{BUILDER_RUNS}/run-other-project");
    assert_eq!(
        get(&router, &path, StatusCode::NOT_FOUND).await?,
        json!({"error":"Workflow run not found"})
    );
    assert_eq!(
        get_as(&router, &path, StatusCode::OK, OTHER_PROJECT).await?["runId"],
        json!("run-other-project")
    );
    let generic_path = format!("{GENERIC_RUNS}/run-other-project-generic");
    assert_eq!(
        get(&router, &generic_path, StatusCode::NOT_FOUND).await?,
        json!({"error":"Workflow run not found"})
    );
    assert_eq!(
        get_as(&router, &generic_path, StatusCode::OK, OTHER_PROJECT).await?["runId"],
        json!("run-other-project-generic")
    );
    Ok(())
}
