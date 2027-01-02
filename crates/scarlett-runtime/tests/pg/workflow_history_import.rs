use std::{error::Error, num::NonZeroU32};

use scarlett_runtime::pg::{
    thread_session_store::suspended_runs_for_thread,
    workflow_history_import::{
        WorkflowHistoryImportError, WorkflowHistoryImportOutcome, WorkflowHistoryImportPage,
        import_workflow_history_v1, import_workflow_history_v1_page,
    },
    workflow_lifecycle::{WorkflowLifecycleError, delete_claimed_v2_workflow_run},
    workflow_owner_leases::{claim_run_ownership, get_run_ownership, renew_run_ownership},
    workflow_run_checkpoints::{WorkflowRunCheckpointRequest, write_workflow_run_checkpoint},
    workflow_schema::initialize_public_workflow_schema,
    workflow_step_reads::{
        SuspendedResource, SuspendedWorkflowFilter, SuspendedWorkflowReadError,
        load_suspended_workflow_metadata,
    },
    workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError},
};
use serde_json::{Value, json};
use sqlx::PgPool;

#[path = "support/mod.rs"]
mod support;

const OLDER_SCHEMA: &str = r#"
CREATE SCHEMA legacy;
CREATE TABLE legacy.scarlett_workflow_snapshot (
    workflow_name text NOT NULL,
    run_id text NOT NULL,
    "resourceId" text,
    project_id text,
    snapshot jsonb NOT NULL,
    "createdAt" timestamp NOT NULL,
    "updatedAt" timestamp NOT NULL,
    PRIMARY KEY (workflow_name, run_id)
);
"#;

async fn setup(pool: &PgPool) -> Result<(), Box<dyn Error>> {
    initialize_public_workflow_schema(pool).await?;
    sqlx::raw_sql(OLDER_SCHEMA).execute(pool).await?;
    sqlx::raw_sql(
        "CREATE TABLE public.factory_projects (id text PRIMARY KEY, org_id text NOT NULL); \
         CREATE TABLE public.factory_run_bindings (\
             id text PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL, \
             thread_id text NOT NULL, resource_id text NOT NULL); \
         INSERT INTO public.factory_projects VALUES ('project-a', 'org'); \
         ALTER TABLE public.scarlett_workflow_runs ALTER COLUMN project_id SET DEFAULT 'project-a'; \
         ALTER TABLE public.scarlett_workflow_snapshot ALTER COLUMN project_id SET DEFAULT 'project-a'; \
         ALTER TABLE legacy.scarlett_workflow_snapshot ALTER COLUMN project_id SET DEFAULT 'project-a'",
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn bind_project(
    pool: &PgPool,
    id: &str,
    thread_id: &str,
    resource_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.factory_run_bindings \
         (id, org_id, factory_project_id, thread_id, resource_id) \
         VALUES ($1, 'org', 'project-a', $2, $3)",
    )
    .bind(id)
    .bind(thread_id)
    .bind(resource_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_older(
    pool: &PgPool,
    workflow: &str,
    run: &str,
    snapshot: Value,
    created_at: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO legacy.scarlett_workflow_snapshot
           (workflow_name, run_id, "resourceId", project_id, snapshot, "createdAt", "updatedAt")
           VALUES ($1, $2, 'resource-v1', 'project-a', $3, $4::timestamp, $4::timestamp)"#,
    )
    .bind(workflow)
    .bind(run)
    .bind(sqlx::types::Json(snapshot))
    .bind(created_at)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO public.factory_run_bindings \
         (id, org_id, factory_project_id, thread_id, resource_id) \
         VALUES ($1, 'org', 'project-a', '', 'resource-v1')",
    )
    .bind(format!("{workflow}:{run}"))
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_public_older(
    pool: &PgPool,
    workflow: &str,
    run: &str,
    snapshot: Value,
    created_at: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_snapshot
           (workflow_name, run_id, "resourceId", project_id, snapshot, "createdAt", "updatedAt")
           VALUES ($1, $2, 'resource-v1', 'project-a', $3, $4::timestamp, $4::timestamp)"#,
    )
    .bind(workflow)
    .bind(run)
    .bind(sqlx::types::Json(snapshot))
    .bind(created_at)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO public.factory_run_bindings \
         (id, org_id, factory_project_id, thread_id, resource_id) \
         VALUES ($1, 'org', 'project-a', '', 'resource-v1')",
    )
    .bind(format!("{workflow}:{run}"))
    .execute(pool)
    .await?;
    Ok(())
}

async fn wait_for_locking_queries(
    pool: &PgPool,
    pattern: &str,
    expected: i64,
) -> Result<(), Box<dyn Error>> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database()
               AND wait_event_type = 'Lock'
               AND cardinality(pg_blocking_pids(pid)) > 0
               AND query LIKE $1",
        )
        .bind(pattern)
        .fetch_one(pool)
        .await?;
        if waiting >= expected {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(std::io::Error::other(
                "timed out waiting for expected PostgreSQL lock waits",
            )
            .into());
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

async fn run_expired_owner_lock_order_case(
    pool: &PgPool,
    workflow: &'static str,
    run_id: &'static str,
    checkpoint_writer: bool,
) -> Result<(), Box<dyn Error>> {
    insert_older(
        pool,
        workflow,
        run_id,
        json!({"status":"legacy"}),
        "2024-01-01 00:00:00",
    )
    .await
    .map_err(|error| std::io::Error::other(format!("insert test legacy snapshot: {error}")))?;
    let expired = claim_run_ownership(pool, run_id, "expired-writer", 0, false, None)
        .await
        .map_err(|error| std::io::Error::other(format!("claim expired owner: {error}")))?;
    let generation = expired
        .record
        .ok_or("expired claim has no owner record")?
        .generation;
    let fence = RunWriteFence {
        run_id,
        generation,
        owner_id: "expired-writer",
    };
    let mut owner_row_holder = pool.begin().await?;
    sqlx::query(
        "SELECT \"runId\" FROM public.scarlett_workflow_run_owners WHERE \"runId\" = $1 FOR SHARE",
    )
    .bind(run_id)
    .fetch_one(&mut *owner_row_holder)
    .await?;

    let import_pool = pool.clone();
    let workflow_owned = workflow.to_owned();
    let run_id_owned = run_id.to_owned();
    let runtime = tokio::runtime::Handle::current();
    let importer = tokio::task::spawn_blocking(move || {
        runtime.block_on(import_workflow_history_v1(
            &import_pool,
            "legacy",
            &workflow_owned,
            &run_id_owned,
        ))
    });
    wait_for_locking_queries(
        pool,
        "%FROM public.scarlett_workflow_run_owners%FOR UPDATE%",
        1,
    )
    .await?;

    let writer_pool = pool.clone();
    let writer = tokio::spawn(async move {
        if checkpoint_writer {
            let steps = serde_json::Map::new();
            matches!(
                write_workflow_run_checkpoint(
                    &writer_pool,
                    WorkflowRunCheckpointRequest {
                        workflow_name: workflow,
                        run_id,
                        resource_id: None,
                        project_id: Some("project-a"),
                        thread_id: None,
                        header: &json!({"status":"writer"}),
                        steps: &steps,
                        state: None,
                        state_base: None,
                        state_patch: None,
                        expected_status: None,
                        fence: Some(fence),
                    },
                )
                .await,
                Err(
                    scarlett_runtime::pg::workflow_run_checkpoints::WorkflowRunCheckpointError::Fence(
                        WorkflowWriteFenceError::Conflict { .. }
                    )
                )
            )
        } else {
            matches!(
                delete_claimed_v2_workflow_run(&writer_pool, workflow, fence).await,
                Err(WorkflowLifecycleError::Fence(
                    WorkflowWriteFenceError::Conflict { .. }
                ))
            )
        }
    });
    wait_for_locking_queries(pool, "%scarlett:workflow-owner%", 1).await?;
    let writer_holds_owner_relation_lock: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM pg_stat_activity a
             JOIN pg_locks l ON l.pid = a.pid
             WHERE a.datname = current_database()
               AND a.wait_event_type = 'Lock'
               AND a.query LIKE '%scarlett:workflow-owner%'
               AND l.relation = 'public.scarlett_workflow_run_owners'::regclass
               AND l.mode = 'RowShareLock'
               AND l.granted
         )",
    )
    .fetch_one(pool)
    .await?;
    assert!(!writer_holds_owner_relation_lock);
    owner_row_holder.commit().await?;

    assert_eq!(
        importer.await??,
        WorkflowHistoryImportOutcome::Imported { entries: 0 },
    );
    assert!(writer.await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn replace_native_adopts_proven_project_and_skips_conflicts() -> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        setup(&pool).await?;
        for (label, source_project, native_project) in [
            ("both-null", None, None),
            ("null-source", None, Some("project-a")),
            ("null-native", Some("project-a"), None),
            ("stored-fallback", Some("project-a"), None),
            ("foreign", Some("project-b"), Some("project-a")),
        ] {
            let workflow = format!("replace-{label}");
            if label == "null-native" {
                bind_project(&pool, "replace-null-native", "", "resource-v1").await?;
            }
            sqlx::query(
                "INSERT INTO legacy.scarlett_workflow_snapshot \
                 (workflow_name, run_id, \"resourceId\", project_id, snapshot, \"createdAt\", \"updatedAt\") \
                 VALUES ($1, 'run', 'resource-v1', $2, '{\"status\":\"legacy\"}', \
                         '2024-01-01', '2024-01-01')",
            )
            .bind(&workflow)
            .bind(source_project)
            .execute(&pool)
            .await?;
            sqlx::query(
                "INSERT INTO public.scarlett_workflow_runs \
                 (workflow_name, run_id, project_id, status, header, \"lastSeq\", \"startStateSeq\", \
                  \"stateShared\", \"stateSeq\", \"statePatchCount\", \"statePatchBytes\", \
                  \"runToken\", \"createdAt\", \"updatedAt\") \
                 VALUES ($1, 'run', $2, 'native', '{\"marker\":\"original\"}', 1, 0, false, 0, 0, 0, \
                         'native-token', '2023-01-01', '2023-01-01')",
            )
            .bind(&workflow)
            .bind(native_project)
            .execute(&pool)
            .await?;
            let outcome = import_workflow_history_v1(&pool, "legacy", &workflow, "run").await?;
            let expected = match label {
                "foreign" => WorkflowHistoryImportOutcome::ProjectUnresolved,
                _ => WorkflowHistoryImportOutcome::Imported { entries: 0 },
            };
            assert_eq!(outcome, expected, "{label}");
            let unchanged: (Option<String>, Value, String) = sqlx::query_as(
                "SELECT project_id, header, \"runToken\" FROM public.scarlett_workflow_runs \
                 WHERE workflow_name = $1 AND run_id = 'run'",
            )
            .bind(&workflow)
            .fetch_one(&pool)
            .await?;
            if label == "foreign" {
                assert_eq!(unchanged.0.as_deref(), native_project);
                assert_eq!(unchanged.1, json!({"marker":"original"}));
                assert_eq!(unchanged.2, "native-token");
            } else {
                assert_eq!(unchanged.0.as_deref(), Some("project-a"));
                assert_eq!(unchanged.1["status"], "legacy");
                assert_ne!(unchanged.2, "native-token");
            }
        }

        insert_older(
            &pool,
            "replace-matching",
            "run",
            json!({"status":"legacy"}),
            "2024-01-01 00:00:00",
        )
        .await?;
        sqlx::query(
            "INSERT INTO public.scarlett_workflow_runs \
             (workflow_name, run_id, project_id, status, header, \"lastSeq\", \"startStateSeq\", \
              \"stateShared\", \"stateSeq\", \"statePatchCount\", \"statePatchBytes\", \
              \"runToken\", \"createdAt\", \"updatedAt\") \
             VALUES ('replace-matching', 'run', 'project-a', 'native', '{\"marker\":\"original\"}', \
                     1, 0, false, 0, 0, 0, 'native-token', '2023-01-01', '2023-01-01')",
        )
        .execute(&pool)
        .await?;
        assert_eq!(
            import_workflow_history_v1(&pool, "legacy", "replace-matching", "run").await?,
            WorkflowHistoryImportOutcome::Imported { entries: 0 }
        );
        let replaced: (Option<String>, Value) = sqlx::query_as(
            "SELECT project_id, header FROM public.scarlett_workflow_runs \
             WHERE workflow_name = 'replace-matching' AND run_id = 'run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(replaced.0.as_deref(), Some("project-a"));
        assert_eq!(replaced.1["status"], "legacy");

        sqlx::query(
            "INSERT INTO public.factory_projects VALUES ('project-b', 'org')",
        )
        .execute(&pool)
        .await?;
        insert_older(
            &pool,
            "contradictory-resource",
            "run",
            json!({"status":"legacy","threadId":"thread-match"}),
            "2024-01-01 00:00:00",
        )
        .await?;
        sqlx::query(
            "UPDATE public.factory_run_bindings \
             SET thread_id = 'thread-match', resource_id = 'other-resource' \
             WHERE id = 'contradictory-resource:run'",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO public.factory_run_bindings \
             (id, org_id, factory_project_id, thread_id, resource_id) \
             VALUES ('contradictory-resource-other', 'org', 'project-b', 'other-thread', 'resource-v1')",
        )
        .execute(&pool)
        .await?;
        assert_eq!(
            import_workflow_history_v1(&pool, "legacy", "contradictory-resource", "run").await?,
            WorkflowHistoryImportOutcome::ProjectUnresolved
        );
        let unresolved: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.scarlett_workflow_runs \
             WHERE workflow_name = 'contradictory-resource'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(unresolved, 0);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn imports_v1_history_once_without_changing_source_or_run_identity()
-> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        setup(&pool).await?;
        bind_project(&pool, "legacy-flow", "thread-imported", "resource-v1").await?;
        let snapshot = json!({
            "status": "suspended",
            "requestContext": {"kept": true},
            "__scarlettNativeProcessor": true,
            "context": {
                "input": {"status": "success", "output": {"prompt": "hello"}, "agentId": "import-agent"},
                "step": {"status": "suspended", "suspendPayload": {
                    "token": 7,
                    "__streamState": {"messageList": {"memoryInfo": {
                        "threadId": "thread-imported",
                        "resourceId": "resource-v1"
                    }}}
                }},
                "__state": {"counter": 2}
            }
        });
        insert_older(
            &pool,
            "legacy-flow",
            "legacy-run",
            snapshot.clone(),
            "2024-01-02 03:04:05.123456",
        )
        .await?;
        let first =
            import_workflow_history_v1(&pool, "legacy", "legacy-flow", "legacy-run").await?;
        assert_eq!(first, WorkflowHistoryImportOutcome::Imported { entries: 3 });
        assert_eq!(
            import_workflow_history_v1(&pool, "legacy", "legacy-flow", "legacy-run").await?,
            WorkflowHistoryImportOutcome::AlreadyImported,
        );

        let source: Value = sqlx::query_scalar(
            "SELECT snapshot FROM legacy.scarlett_workflow_snapshot \
             WHERE workflow_name = 'legacy-flow' AND run_id = 'legacy-run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(source, snapshot);

        let native: (String, String, Option<String>, Value, i32, i32, String) = sqlx::query_as(
            "SELECT status, \"runToken\", \"resourceId\", header, \"lastSeq\", \"stateSeq\", \
             \"createdAt\"::text FROM public.scarlett_workflow_runs \
             WHERE workflow_name = 'legacy-flow' AND run_id = 'legacy-run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(native.0, "suspended");
        assert!(!native.1.is_empty());
        assert_eq!(native.2.as_deref(), Some("resource-v1"));
        let imported_thread: Option<String> = sqlx::query_scalar(
            "SELECT \"threadId\" FROM public.scarlett_workflow_runs \
             WHERE workflow_name = 'legacy-flow' AND run_id = 'legacy-run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(imported_thread.as_deref(), Some("thread-imported"));
        let unrelated: Vec<i32> = sqlx::query_scalar(
            r#"INSERT INTO public.scarlett_workflow_runs
                (workflow_name, run_id, "resourceId", "threadId", status, header, "lastSeq",
                 "startStateSeq", "stateShared", "stateSeq", "statePatchCount", "statePatchBytes",
                 "runToken", "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
               SELECT 'legacy-flow', 'unrelated-' || n, 'resource-v1', 'unrelated-thread', 'suspended',
                      '{"status":"suspended"}'::jsonb, 0, 0, false, 0, 0, 0,
                      'unrelated-token', now(), now(), now(), now()
               FROM generate_series(1, 501) AS n
               RETURNING 1"#,
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(unrelated.len(), 501);
        let workflows = ["legacy-flow"];
        let oversized = load_suspended_workflow_metadata(
            &pool,
            SuspendedWorkflowFilter {
                workflow_names: &workflows,
                resource: SuspendedResource::Exact("resource-v1"),
                ..Default::default()
            },
        )
        .await;
        assert!(matches!(
            oversized,
            Err(SuspendedWorkflowReadError::Budget)
        ));
        let rows = load_suspended_workflow_metadata(
            &pool,
            SuspendedWorkflowFilter {
                workflow_names: &workflows,
                thread_id: Some("thread-imported"),
                resource: SuspendedResource::Exact("resource-v1"),
                ..Default::default()
            },
        )
        .await?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].run_id, "legacy-run");
        assert_eq!(rows[0].thread_id, "thread-imported");
        let suspended = suspended_runs_for_thread(
            &pool,
            "import-agent",
            Some("legacy-flow"),
            Some("thread-imported"),
            Some("resource-v1"),
        )
        .await?;
        assert_eq!(suspended.len(), 1);
        assert_eq!(suspended[0].run_id, "legacy-run");
        sqlx::query(
            "DELETE FROM public.scarlett_workflow_runs \
             WHERE workflow_name = 'legacy-flow' AND run_id LIKE 'unrelated-%'",
        )
        .execute(&pool)
        .await?;
        assert_eq!(native.3["requestContext"], json!({"kept": true}));
        assert!(native.3.get("__scarlettNativeProcessor").is_none());
        assert_eq!((native.4, native.5), (3, 3));
        assert!(native.6.starts_with("2024-01-02 03:04:05.123456"));

        let entries: Vec<(i32, String, Option<String>, Option<Value>)> = sqlx::query_as(
            "SELECT seq, kind, step_id, payload FROM public.scarlett_workflow_run_entries \
             WHERE workflow_name = 'legacy-flow' AND run_id = 'legacy-run' ORDER BY seq",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].1, "step");
        assert_eq!(entries[0].2.as_deref(), Some("step"));
        assert_eq!(entries[1].1, "step");
        assert_eq!(entries[1].2.as_deref(), Some("input"));
        assert_eq!(entries[2].1, "state");
        assert_eq!(entries[2].3.as_ref(), Some(&json!({"counter": 2})));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn import_rejects_engine_pinned_native_runs_and_legacy_markers() -> Result<(), Box<dyn Error>>
{
    support::with_scratch_database("", |pool| async move {
        setup(&pool).await?;
        insert_older(
            &pool,
            "pinned-native",
            "run",
            json!({"status":"suspended","context":{"legacy":{"ok":true}}}),
            "2024-01-02 00:00:00",
        )
        .await?;
        sqlx::query(
            "INSERT INTO public.scarlett_workflow_runs \
             (workflow_name, run_id, status, header, \"lastSeq\", \"startStateSeq\", \
              \"stateShared\", \"stateSeq\", \"statePatchCount\", \"statePatchBytes\", \
              \"runToken\", \"createdAt\", \"updatedAt\") \
             VALUES ('pinned-native', 'run', 'running', \
                     '{\"status\":\"running\",\"scarlettEngine\":\"scarlett-v1\",\"scarlettDigest\":\"native-digest\"}', \
                     1, 0, false, 0, 0, 0, 'native-token', '2024-01-01', '2024-01-01')",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO public.scarlett_workflow_engine_events \
             (workflow_name, run_id, seq, digest, record, total_bytes) \
             VALUES ('pinned-native', 'run', 1, 'native-digest', '{\"kind\":\"native\"}', 22)",
        )
        .execute(&pool)
        .await?;
        assert!(matches!(
            import_workflow_history_v1(&pool, "legacy", "pinned-native", "run").await,
            Err(WorkflowHistoryImportError::EnginePinned { .. })
        ));
        let native: (Value, String) = sqlx::query_as(
            "SELECT header, \"runToken\" FROM public.scarlett_workflow_runs \
             WHERE workflow_name = 'pinned-native' AND run_id = 'run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(native.0["scarlettDigest"], "native-digest");
        assert_eq!(native.1, "native-token");
        let event_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.scarlett_workflow_engine_events \
             WHERE workflow_name = 'pinned-native' AND run_id = 'run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(event_count, 1);
        let source_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM legacy.scarlett_workflow_snapshot \
             WHERE workflow_name = 'pinned-native' AND run_id = 'run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(source_count, 1);

        insert_older(
            &pool,
            "forged-legacy",
            "run",
            json!({"status":"suspended","scarlettEngine":"scarlett-v1","scarlettDigest":"forged"}),
            "2024-01-01 00:00:00",
        )
        .await?;
        assert!(matches!(
            import_workflow_history_v1(&pool, "legacy", "forged-legacy", "run").await,
            Err(WorkflowHistoryImportError::EnginePinned { .. })
        ));
        let forged_native_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.scarlett_workflow_runs \
             WHERE workflow_name = 'forged-legacy' AND run_id = 'run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(forged_native_count, 0);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn native_winner_and_tie_policy_do_not_overwrite_the_wrong_owner()
-> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        setup(&pool).await?;
        for workflow in ["native-wins", "legacy-wins"] {
            insert_older(
                &pool,
                workflow,
                "run",
                json!({"status":"legacy","context":{"legacy":{"ok":true}}}),
                "2024-01-01 00:00:00",
            )
            .await?;
        }
        for (workflow, created_at) in [
            ("native-wins", "2024-01-02 00:00:00"),
            ("legacy-wins", "2024-01-01 00:00:00"),
        ] {
            sqlx::query(
                "INSERT INTO public.scarlett_workflow_runs \
                 (workflow_name, run_id, status, header, \"lastSeq\", \"startStateSeq\", \
                  \"stateShared\", \"stateSeq\", \"statePatchCount\", \"statePatchBytes\", \
                  \"runToken\", \"createdAt\", \"updatedAt\") \
                 VALUES ($1, 'run', 'native', '{\"native\":true}', 1, 0, false, 0, 0, 0, \
                         'stable-native-token', $2::timestamp, $2::timestamp)",
            )
            .bind(workflow)
            .bind(created_at)
            .execute(&pool)
            .await?;
            sqlx::query(
                "INSERT INTO public.scarlett_workflow_run_entries \
                 (workflow_name, run_id, seq, kind, step_id, payload) \
                 VALUES ($1, 'run', 1, 'step', 'native-step', '{\"keep\":true}')",
            )
            .bind(workflow)
            .execute(&pool)
            .await?;
        }

        assert_eq!(
            import_workflow_history_v1(&pool, "legacy", "native-wins", "run").await?,
            WorkflowHistoryImportOutcome::NativeWon,
        );
        let native: (String, Value, String) = sqlx::query_as(
            "SELECT status, header, \"runToken\" FROM public.scarlett_workflow_runs \
             WHERE workflow_name = 'native-wins' AND run_id = 'run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            native,
            (
                "native".to_owned(),
                json!({"native": true}),
                "stable-native-token".to_owned()
            )
        );

        assert_eq!(
            import_workflow_history_v1(&pool, "legacy", "legacy-wins", "run").await?,
            WorkflowHistoryImportOutcome::Imported { entries: 1 },
        );
        let migrated: (String, Value, i32, String) = sqlx::query_as(
            "SELECT status, header, \"lastSeq\", \"runToken\" FROM public.scarlett_workflow_runs \
             WHERE workflow_name = 'legacy-wins' AND run_id = 'run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(migrated.0, "legacy");
        let archived_native: Value = sqlx::query_scalar(
            "SELECT displaced_native FROM public.scarlett_workflow_v1_retired \
             WHERE source_schema = 'legacy' AND workflow_name = 'legacy-wins' AND run_id = 'run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(archived_native["run"]["runToken"], "stable-native-token");
        assert_eq!(archived_native["entries"][0]["step_id"], "native-step");
        assert_ne!(migrated.3, "stable-native-token");
        assert_eq!(migrated.2, 1);
        let native_entries: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.scarlett_workflow_run_entries \
             WHERE workflow_name = 'legacy-wins' AND run_id = 'run' \
               AND step_id = 'native-step'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(native_entries, 0);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn pages_atomically_retire_native_and_imported_histories_without_resurrection()
-> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        setup(&pool).await?;
        insert_public_older(
            &pool,
            "legacy-winner",
            "run",
            json!({"status":"success","context":{"step":{"ok":true}}}),
            "2024-01-01 00:00:00",
        )
        .await?;
        insert_public_older(
            &pool,
            "native-winner",
            "run",
            json!({"status":"success","context":{"legacy":{"kept":true}}}),
            "2024-01-01 00:00:00",
        )
        .await?;
        sqlx::query(
            "INSERT INTO public.scarlett_workflow_runs \
             (workflow_name, run_id, status, header, \"lastSeq\", \"startStateSeq\", \
              \"stateShared\", \"stateSeq\", \"statePatchCount\", \"statePatchBytes\", \
              \"runToken\", \"createdAt\", \"updatedAt\") \
             VALUES ('legacy-winner', 'run', 'success', '{\"native\":true}', 1, 0, false, 0, 0, 0, \
                     'native-old-token', '2023-01-01', '2023-01-01'), \
                    ('native-winner', 'run', 'success', '{\"native\":true}', 0, 0, false, 0, 0, 0, \
                     'native-new-token', '2024-01-02', '2024-01-02')",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO public.scarlett_workflow_run_entries \
             (workflow_name, run_id, seq, kind, step_id, payload) \
             VALUES ('legacy-winner', 'run', 1, 'step', 'native-step', '{\"durable\":true}')",
        )
        .execute(&pool)
        .await?;
        assert_eq!(
            import_workflow_history_v1_page(&pool, NonZeroU32::new(1).ok_or("nonzero")?).await?,
            WorkflowHistoryImportPage::Progress { retired: NonZeroU32::new(1).ok_or("nonzero")? },
        );
        assert_eq!(
            import_workflow_history_v1_page(&pool, NonZeroU32::new(1).ok_or("nonzero")?).await?,
            WorkflowHistoryImportPage::Progress { retired: NonZeroU32::new(1).ok_or("nonzero")? },
        );
        assert_eq!(
            import_workflow_history_v1_page(&pool, NonZeroU32::new(1).ok_or("nonzero")?).await?,
            WorkflowHistoryImportPage::Complete,
        );
        let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_workflow_snapshot")
            .fetch_one(&pool)
            .await?;
        assert_eq!(remaining, 0);
        let older_archive: Value = sqlx::query_scalar(
            "SELECT displaced_native FROM public.scarlett_workflow_v1_retired \
             WHERE source_schema = 'public' AND workflow_name = 'legacy-winner' AND run_id = 'run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(older_archive["run"]["runToken"], "native-old-token");
        assert_eq!(older_archive["entries"][0]["step_id"], "native-step");
        let native_loser: String = sqlx::query_scalar(
            "SELECT snapshot_text FROM public.scarlett_workflow_v1_retired \
             WHERE source_schema = 'public' AND workflow_name = 'native-winner' AND run_id = 'run'",
        )
        .fetch_one(&pool)
        .await?;
        assert!(native_loser.contains("\"legacy\": {\"kept\": true}"));
        sqlx::query("DELETE FROM public.scarlett_workflow_runs WHERE workflow_name = 'native-winner' AND run_id = 'run'")
            .execute(&pool)
            .await?;
        assert_eq!(
            import_workflow_history_v1_page(&pool, NonZeroU32::new(1).ok_or("nonzero")?).await?,
            WorkflowHistoryImportPage::Complete,
        );
        let resurrected: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.scarlett_workflow_runs WHERE workflow_name = 'native-winner' AND run_id = 'run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(resurrected, 0);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn page_cutover_skips_and_retains_ambiguous_active_and_nonterminal_source()
-> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        setup(&pool).await?;
        insert_public_older(&pool, "active", "run", json!({"status":"success"}), "2024-01-01 00:00:00").await?;
        claim_run_ownership(&pool, "run", "active-page-owner", 60_000, false, None).await?;
        assert_eq!(
            import_workflow_history_v1_page(&pool, NonZeroU32::new(1).ok_or("nonzero")?).await?,
            WorkflowHistoryImportPage::Skipped {
                count: NonZeroU32::new(1).ok_or("nonzero")?
            }
        );
        let reason: String = sqlx::query_scalar(
            "SELECT skip_reason FROM public.scarlett_workflow_v1_retired WHERE workflow_name = 'active'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(reason, "active owner");
        let retained: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_workflow_snapshot WHERE workflow_name = 'active'")
            .fetch_one(&pool)
            .await?;
        assert_eq!(retained, 1);
        sqlx::query("DELETE FROM public.scarlett_workflow_snapshot WHERE workflow_name = 'active'")
            .execute(&pool)
            .await?;
        sqlx::query("DELETE FROM public.scarlett_workflow_run_owners WHERE \"runId\" = 'run'")
            .execute(&pool)
            .await?;

        insert_public_older(&pool, "nonterminal-v1", "run", json!({"status":"running"}), "2024-01-01 00:00:00").await?;
        assert_eq!(
            import_workflow_history_v1_page(&pool, NonZeroU32::new(1).ok_or("nonzero")?).await?,
            WorkflowHistoryImportPage::Skipped {
                count: NonZeroU32::new(1).ok_or("nonzero")?
            }
        );
        let retained: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_workflow_snapshot WHERE workflow_name = 'nonterminal-v1'")
            .fetch_one(&pool)
            .await?;
        assert_eq!(retained, 1);
        sqlx::query("DELETE FROM public.scarlett_workflow_snapshot WHERE workflow_name = 'nonterminal-v1'")
            .execute(&pool)
            .await?;

        sqlx::query("ALTER TABLE public.scarlett_workflow_snapshot DROP CONSTRAINT public_scarlett_workflow_snapshot_workflow_name_run_id_key")
            .execute(&pool)
            .await?;
        insert_public_older(&pool, "ambiguous", "run", json!({"status":"success"}), "2024-01-01 00:00:00").await?;
        insert_public_older(&pool, "ambiguous", "run", json!({"status":"success"}), "2024-01-02 00:00:00").await?;
        assert_eq!(
            import_workflow_history_v1_page(&pool, NonZeroU32::new(1).ok_or("nonzero")?).await?,
            WorkflowHistoryImportPage::Skipped {
                count: NonZeroU32::new(1).ok_or("nonzero")?
            }
        );
        let retained: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_workflow_snapshot WHERE workflow_name = 'ambiguous'")
            .fetch_one(&pool)
            .await?;
        assert_eq!(retained, 2);
        assert_eq!(
            import_workflow_history_v1_page(&pool, NonZeroU32::new(1).ok_or("nonzero")?).await?,
            WorkflowHistoryImportPage::Complete
        );
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn page_skips_a_broken_row_and_imports_rows_on_both_sides() -> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        setup(&pool).await?;
        for workflow in ["a-good", "m-broken", "z-good"] {
            insert_public_older(
                &pool,
                workflow,
                "run",
                json!({"status":"success"}),
                "2024-01-01 00:00:00",
            )
            .await?;
        }
        sqlx::raw_sql(
            "CREATE FUNCTION public.reject_broken_import() RETURNS trigger LANGUAGE plpgsql AS $fn$ \
             BEGIN RAISE EXCEPTION 'broken row' USING ERRCODE = 'P0001'; END $fn$; \
             CREATE TRIGGER reject_broken_import BEFORE INSERT ON public.scarlett_workflow_runs \
             FOR EACH ROW WHEN (NEW.run_id = 'run' AND NEW.workflow_name = 'm-broken') \
             EXECUTE FUNCTION public.reject_broken_import()",
        )
        .execute(&pool)
        .await?;
        assert_eq!(
            import_workflow_history_v1_page(&pool, NonZeroU32::new(3).ok_or("nonzero")?).await?,
            WorkflowHistoryImportPage::Progress {
                retired: NonZeroU32::new(2).ok_or("nonzero")?
            }
        );
        let imported: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.scarlett_workflow_runs \
             WHERE workflow_name IN ('a-good', 'z-good')",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(imported, 2);
        let broken_run: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.scarlett_workflow_runs WHERE workflow_name = 'm-broken'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(broken_run, 0);
        let retained: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.scarlett_workflow_snapshot WHERE workflow_name = 'm-broken'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(retained, 1);
        let skip: (String, String) = sqlx::query_as(
            "SELECT run_id, skip_reason FROM public.scarlett_workflow_v1_retired \
             WHERE workflow_name = 'm-broken'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(skip.0, "run");
        assert_eq!(skip.1, "row database error P0001");
        assert_eq!(
            import_workflow_history_v1_page(&pool, NonZeroU32::new(3).ok_or("nonzero")?).await?,
            WorkflowHistoryImportPage::Complete
        );
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn unresolved_project_is_retained_until_a_later_boot_can_resolve_it()
-> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        setup(&pool).await?;
        sqlx::query(
            "INSERT INTO public.scarlett_workflow_snapshot \
             (workflow_name, run_id, \"resourceId\", project_id, snapshot, \"createdAt\", \"updatedAt\") \
             VALUES ('unresolved', 'run', 'resource-v1', 'project-a', '{\"status\":\"success\"}', now(), now())",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO public.factory_projects VALUES ('project-b', 'org'); \
             INSERT INTO public.factory_run_bindings \
             (id, org_id, factory_project_id, thread_id, resource_id) \
             VALUES ('unresolved-binding', 'org', 'project-b', '', 'resource-v1')",
        )
        .execute(&pool)
        .await?;
        assert_eq!(
            import_workflow_history_v1_page(&pool, NonZeroU32::new(1).ok_or("nonzero")?).await?,
            WorkflowHistoryImportPage::Skipped {
                count: NonZeroU32::new(1).ok_or("nonzero")?
            }
        );
        assert_eq!(
            import_workflow_history_v1_page(&pool, NonZeroU32::new(1).ok_or("nonzero")?).await?,
            WorkflowHistoryImportPage::Complete
        );
        let retained: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.scarlett_workflow_snapshot WHERE workflow_name = 'unresolved'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(retained, 1);
        sqlx::query(
            "UPDATE public.factory_run_bindings SET factory_project_id = 'project-a' \
             WHERE id = 'unresolved-binding'",
        )
        .execute(&pool)
        .await?;
        scarlett_runtime::pg::workflow_history_import::retry_unresolved_imports(&pool).await?;
        assert_eq!(
            import_workflow_history_v1_page(&pool, NonZeroU32::new(1).ok_or("nonzero")?).await?,
            WorkflowHistoryImportPage::Progress {
                retired: NonZeroU32::new(1).ok_or("nonzero")?
            }
        );
        let project: Option<String> = sqlx::query_scalar(
            "SELECT project_id FROM public.scarlett_workflow_runs WHERE workflow_name = 'unresolved'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(project.as_deref(), Some("project-a"));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn expired_owner_fenced_writers_follow_import_lock_order() -> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        setup(&pool).await?;
        run_expired_owner_lock_order_case(
            &pool,
            "fenced-checkpoint-order",
            "fenced-checkpoint-run",
            true,
        )
        .await?;
        run_expired_owner_lock_order_case(&pool, "fenced-delete-order", "fenced-delete-run", false)
            .await?;
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn active_owner_and_shared_state_history_are_left_untouched() -> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        setup(&pool).await?;
        insert_older(
            &pool,
            "active",
            "active-run",
            json!({"status":"legacy"}),
            "2024-01-01 00:00:00",
        )
        .await?;
        insert_older(
            &pool,
            "shared",
            "shared-run",
            json!({"status":"legacy"}),
            "2024-01-01 00:00:00",
        )
        .await?;
        insert_older(
            &pool,
            "expired",
            "expired-run",
            json!({"status":"legacy"}),
            "2024-01-01 00:00:00",
        )
        .await?;
        sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_runs
               (workflow_name, run_id, status, header, "lastSeq", "startStateSeq",
                "stateShared", "stateSeq", "statePatchCount", "statePatchBytes",
                "runToken", "createdAt", "updatedAt")
               VALUES ('shared-base', 'shared-base-run', 'native', '{}', 1, 0, false, 0, 0, 0,
                       'shared-base-token', '2024-01-01', '2024-01-01')"#,
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_run_entries
               (workflow_name, run_id, seq, kind, payload)
               VALUES ('shared-base', 'shared-base-run', 1, 'state', '{"ok":true}')"#,
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_run_entries
               (workflow_name, run_id, seq, kind, payload)
               VALUES ('shared-child', 'shared-child-run', 1, 'state-base',
                       '{"workflowName":"shared-base","runId":"shared-base-run","seq":1}')"#,
        )
        .execute(&pool)
        .await?;
        insert_older(
            &pool,
            "shared-base",
            "shared-base-run",
            json!({"status":"legacy"}),
            "2024-01-01 00:00:00",
        )
        .await?;
        claim_run_ownership(&pool, "active-run", "active-writer", 60_000, false, None).await?;
        let expired_claim =
            claim_run_ownership(&pool, "expired-run", "expired-writer", 0, false, None).await?;
        let old_generation = expired_claim
            .record
            .as_ref()
            .ok_or("expired claim should have a record")?
            .generation;
        assert!(
            !expired_claim
                .record
                .as_ref()
                .is_some_and(|record| record.live)
        );
        assert_eq!(
            import_workflow_history_v1(&pool, "legacy", "active", "active-run").await?,
            WorkflowHistoryImportOutcome::ActiveOwner,
        );
        sqlx::query(
            "INSERT INTO public.scarlett_workflow_runs \
             (workflow_name, run_id, status, header, \"lastSeq\", \"startStateSeq\", \
              \"stateShared\", \"stateSeq\", \"statePatchCount\", \"statePatchBytes\", \
              \"runToken\", \"createdAt\", \"updatedAt\") \
             VALUES ('shared', 'shared-run', 'native', '{}', 0, 0, false, 0, 0, 0, \
                     'shared-native', '2024-01-01', '2024-01-01')",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO public.scarlett_workflow_run_entries \
             (workflow_name, run_id, seq, kind, payload) \
             VALUES ('shared-child', 'child', 1, 'state-base', \
                     '{\"workflowName\":\"shared\",\"runId\":\"shared-run\",\"seq\":0}')",
        )
        .execute(&pool)
        .await?;
        assert_eq!(
            import_workflow_history_v1(&pool, "legacy", "shared", "shared-run").await?,
            WorkflowHistoryImportOutcome::OlderWinnerBlockedBySharedState,
        );
        assert_eq!(
            import_workflow_history_v1(&pool, "legacy", "shared-base", "shared-base-run").await?,
            WorkflowHistoryImportOutcome::OlderWinnerBlockedBySharedState,
        );
        let unchanged: (Value, String) = sqlx::query_as(
            "SELECT header, \"runToken\" FROM public.scarlett_workflow_runs \
             WHERE workflow_name = 'shared' AND run_id = 'shared-run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(unchanged, (json!({}), "shared-native".to_owned()));
        let older_run_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.scarlett_workflow_runs WHERE workflow_name = 'active'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(older_run_count, 0);
        assert_eq!(
            import_workflow_history_v1(&pool, "legacy", "expired", "expired-run").await?,
            WorkflowHistoryImportOutcome::Imported { entries: 0 },
        );
        let old_owner_renewal = renew_run_ownership(
            &pool,
            "expired-run",
            old_generation,
            "expired-writer",
            60_000,
        )
        .await?;
        assert!(!old_owner_renewal.renewed);
        let current_claim = get_run_ownership(&pool, "expired-run").await?;
        assert!(current_claim.is_some_and(|record| record.generation > old_generation));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn suspended_listing_excludes_threadless_rows_before_budget_and_keeps_scoped_valid_rows()
-> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        setup(&pool).await?;

        bind_project(
            &pool,
            "budget-valid",
            "thread-budget-valid",
            "resource-budget",
        )
        .await?;
        let valid_snapshot = json!({
            "status": "suspended",
            "context": {
                "input": {"status": "success", "agentId": "budget-agent"},
                "step": {"status": "suspended", "suspendPayload": {
                    "__streamState": {"messageList": {"memoryInfo": {
                        "threadId": "thread-budget-valid",
                        "resourceId": "resource-budget"
                    }}}
                }}
            }
        });
        sqlx::query(
            r#"INSERT INTO legacy.scarlett_workflow_snapshot
               (workflow_name, run_id, "resourceId", snapshot, "createdAt", "updatedAt")
               VALUES ('threadless-budget', 'budget-valid', 'resource-budget', $1,
                       '2024-01-02 00:00:00', '2024-01-02 00:00:00')"#,
        )
        .bind(sqlx::types::Json(valid_snapshot))
        .execute(&pool)
        .await?;
        assert!(matches!(
            import_workflow_history_v1(&pool, "legacy", "threadless-budget", "budget-valid")
                .await?,
            WorkflowHistoryImportOutcome::Imported { .. },
        ));

        bind_project(
            &pool,
            "budget-threadless",
            "",
            "resource-budget",
        )
        .await?;
        let threadless_snapshot = json!({
            "status": "suspended",
            "context": {
                "input": {"status": "success", "agentId": "budget-agent"},
                "step": {"status": "suspended", "suspendPayload": {"token": 3}}
            }
        });
        sqlx::query(
            r#"INSERT INTO legacy.scarlett_workflow_snapshot
               (workflow_name, run_id, "resourceId", snapshot, "createdAt", "updatedAt")
               VALUES ('threadless-budget', 'budget-threadless-imported', 'resource-budget', $1,
                       '2024-01-02 00:00:00', '2024-01-02 00:00:00')"#,
        )
        .bind(sqlx::types::Json(threadless_snapshot))
        .execute(&pool)
        .await?;
        assert!(matches!(
            import_workflow_history_v1(
                &pool,
                "legacy",
                "threadless-budget",
                "budget-threadless-imported"
            )
            .await?,
            WorkflowHistoryImportOutcome::Imported { .. },
        ));

        let bulk = sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_runs
               (workflow_name, run_id, "resourceId", "threadId", status, header, "lastSeq",
                "startStateSeq", "stateShared", "stateSeq", "statePatchCount", "statePatchBytes",
                "runToken", "createdAt", "updatedAt")
               SELECT 'threadless-budget', 'budget-threadless-' || lpad(n::text, 3, '0'),
                      'resource-budget',
                      CASE WHEN n = 500 THEN '' END,
                      'suspended', '{"status":"suspended"}'::jsonb, 0, 0, false, 0, 0, 0,
                      'budget-token', '2024-01-02 00:00:00', '2024-01-02 00:00:00'
               FROM generate_series(1, 500) AS n"#,
        )
        .execute(&pool)
        .await?;
        assert_eq!(bulk.rows_affected(), 500);

        bind_project(&pool, "scoped-valid", "scoped-thread", "resource-scoped").await?;
        let scoped_valid = json!({
            "status": "suspended",
            "context": {
                "input": {"status": "success", "agentId": "scoped-agent"},
                "step": {"status": "suspended", "suspendPayload": {
                    "__streamState": {"messageList": {"memoryInfo": {
                        "threadId": "scoped-thread",
                        "resourceId": "resource-scoped"
                    }}}
                }}
            }
        });
        sqlx::query(
            r#"INSERT INTO legacy.scarlett_workflow_snapshot
               (workflow_name, run_id, "resourceId", snapshot, "createdAt", "updatedAt")
               VALUES ('threadless-scoped', 'scoped-valid', 'resource-scoped', $1,
                       '2024-01-02 00:00:00', '2024-01-02 00:00:00')"#,
        )
        .bind(sqlx::types::Json(scoped_valid))
        .execute(&pool)
        .await?;
        assert!(matches!(
            import_workflow_history_v1(&pool, "legacy", "threadless-scoped", "scoped-valid")
                .await?,
            WorkflowHistoryImportOutcome::Imported { .. },
        ));
        bind_project(&pool, "scoped-threadless", "", "resource-scoped").await?;
        let scoped_threadless = json!({
            "status": "suspended",
            "context": {
                "input": {"status": "success", "agentId": "scoped-agent"},
                "step": {"status": "suspended", "suspendPayload": {"token": 9}}
            }
        });
        sqlx::query(
            r#"INSERT INTO legacy.scarlett_workflow_snapshot
               (workflow_name, run_id, "resourceId", snapshot, "createdAt", "updatedAt")
               VALUES ('threadless-scoped', 'scoped-threadless', 'resource-scoped', $1,
                       '2024-01-02 00:00:00', '2024-01-02 00:00:00')"#,
        )
        .bind(sqlx::types::Json(scoped_threadless))
        .execute(&pool)
        .await?;
        assert!(matches!(
            import_workflow_history_v1(&pool, "legacy", "threadless-scoped", "scoped-threadless")
                .await?,
            WorkflowHistoryImportOutcome::Imported { .. },
        ));

        let workflows = ["threadless-budget", "threadless-scoped"];
        let unfiltered = load_suspended_workflow_metadata(
            &pool,
            SuspendedWorkflowFilter {
                workflow_names: &workflows,
                ..Default::default()
            },
        )
        .await?;
        let mut unfiltered_ids: Vec<String> =
            unfiltered.iter().map(|row| row.run_id.clone()).collect();
        unfiltered_ids.sort();
        assert_eq!(
            unfiltered_ids,
            vec!["budget-valid".to_owned(), "scoped-valid".to_owned()]
        );
        assert!(unfiltered.iter().all(|row| !row.thread_id.is_empty()));

        let budget = load_suspended_workflow_metadata(
            &pool,
            SuspendedWorkflowFilter {
                workflow_names: &["threadless-budget"],
                resource: SuspendedResource::Exact("resource-budget"),
                ..Default::default()
            },
        )
        .await?;
        assert_eq!(budget.len(), 1);
        assert_eq!(budget[0].run_id, "budget-valid");
        assert_eq!(budget[0].thread_id, "thread-budget-valid");

        let scoped = load_suspended_workflow_metadata(
            &pool,
            SuspendedWorkflowFilter {
                workflow_names: &["threadless-scoped"],
                thread_id: Some("scoped-thread"),
                ..Default::default()
            },
        )
        .await?;
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].run_id, "scoped-valid");
        assert_eq!(scoped[0].thread_id, "scoped-thread");

        let ghost = load_suspended_workflow_metadata(
            &pool,
            SuspendedWorkflowFilter {
                workflow_names: &["threadless-scoped"],
                thread_id: Some("ghost-thread"),
                ..Default::default()
            },
        )
        .await?;
        assert!(ghost.is_empty());
        Ok(())
    })
    .await
}
