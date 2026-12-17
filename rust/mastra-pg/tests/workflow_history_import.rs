use std::{error::Error, num::NonZeroU32};

use mastra_pg::{
    thread_session_store::suspended_runs_for_thread,
    workflow_step_reads::{
        SuspendedResource, SuspendedWorkflowFilter, SuspendedWorkflowReadError,
        load_suspended_workflow_metadata,
    },
    WorkflowStorageVersion,
    workflow_delete::{WorkflowDeleteError, delete_workflow_run_by_id},
    workflow_history_import::{
        WorkflowHistoryImportError, WorkflowHistoryImportOutcome, WorkflowHistoryImportPage,
        import_workflow_history_v1, import_workflow_history_v1_page,
    },
    workflow_legacy_snapshot::{
        PersistWorkflowSnapshot, WorkflowLegacySnapshotError, persist_workflow_snapshot,
    },
    workflow_owner_leases::{claim_run_ownership, get_run_ownership, renew_run_ownership},
    workflow_schema::initialize_public_workflow_schema,
    workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError},
};
use serde_json::{Value, json};
use sqlx::PgPool;

mod support;

const LEGACY_SCHEMA: &str = r#"
CREATE SCHEMA legacy;
CREATE TABLE legacy.mastra_workflow_snapshot (
    workflow_name text NOT NULL,
    run_id text NOT NULL,
    "resourceId" text,
    snapshot jsonb NOT NULL,
    "createdAt" timestamp NOT NULL,
    "updatedAt" timestamp NOT NULL,
    PRIMARY KEY (workflow_name, run_id)
);
"#;

async fn setup(pool: &PgPool) -> Result<(), Box<dyn Error>> {
    initialize_public_workflow_schema(pool).await?;
    sqlx::raw_sql(LEGACY_SCHEMA).execute(pool).await?;
    Ok(())
}

async fn insert_legacy(
    pool: &PgPool,
    workflow: &str,
    run: &str,
    snapshot: Value,
    created_at: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO legacy.mastra_workflow_snapshot
           (workflow_name, run_id, "resourceId", snapshot, "createdAt", "updatedAt")
           VALUES ($1, $2, 'resource-v1', $3, $4::timestamp, $4::timestamp)"#,
    )
    .bind(workflow)
    .bind(run)
    .bind(sqlx::types::Json(snapshot))
    .bind(created_at)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_public_legacy(
    pool: &PgPool,
    workflow: &str,
    run: &str,
    snapshot: Value,
    created_at: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO public.mastra_workflow_snapshot
           (workflow_name, run_id, "resourceId", snapshot, "createdAt", "updatedAt")
           VALUES ($1, $2, 'resource-v1', $3, $4::timestamp, $4::timestamp)"#,
    )
    .bind(workflow)
    .bind(run)
    .bind(sqlx::types::Json(snapshot))
    .bind(created_at)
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
    legacy_snapshot_writer: bool,
) -> Result<(), Box<dyn Error>> {
    insert_legacy(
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
        "SELECT \"runId\" FROM public.mastra_workflow_run_owners WHERE \"runId\" = $1 FOR SHARE",
    )
    .bind(run_id)
    .fetch_one(&mut *owner_row_holder)
    .await?;

    let import_pool = pool.clone();
    let importer = tokio::spawn(async move {
        import_workflow_history_v1(&import_pool, "legacy", workflow, run_id).await
    });
    wait_for_locking_queries(
        pool,
        "%FROM public.mastra_workflow_run_owners%FOR UPDATE%",
        1,
    )
    .await?;

    let writer_pool = pool.clone();
    let writer = tokio::spawn(async move {
        if legacy_snapshot_writer {
            let snapshot = json!({"status":"writer"});
            matches!(
                persist_workflow_snapshot(
                    &writer_pool,
                    "legacy",
                    PersistWorkflowSnapshot {
                        workflow_name: workflow,
                        run_id,
                        resource_id: None,
                        snapshot: &snapshot,
                        created_at: None,
                        updated_at: None,
                        expected_status: None,
                    },
                    Some(fence),
                )
                .await,
                Err(WorkflowLegacySnapshotError::Fence(
                    WorkflowWriteFenceError::Conflict { .. }
                ))
            )
        } else {
            matches!(
                delete_workflow_run_by_id(
                    &writer_pool,
                    workflow,
                    run_id,
                    Some(WorkflowStorageVersion::V2),
                    Some(fence),
                )
                .await,
                Err(WorkflowDeleteError::Fence(
                    WorkflowWriteFenceError::Conflict { .. }
                ))
            )
        }
    });
    wait_for_locking_queries(pool, "%mastra:workflow-owner%", 1).await?;
    let writer_holds_owner_relation_lock: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM pg_stat_activity a
             JOIN pg_locks l ON l.pid = a.pid
             WHERE a.datname = current_database()
               AND a.wait_event_type = 'Lock'
               AND a.query LIKE '%mastra:workflow-owner%'
               AND l.relation = 'public.mastra_workflow_run_owners'::regclass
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
async fn imports_v1_history_once_without_changing_source_or_run_identity()
-> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        setup(&pool).await?;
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
        insert_legacy(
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
            "SELECT snapshot FROM legacy.mastra_workflow_snapshot \
             WHERE workflow_name = 'legacy-flow' AND run_id = 'legacy-run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(source, snapshot);

        let native: (String, String, Option<String>, Value, i32, i32, String) = sqlx::query_as(
            "SELECT status, \"runToken\", \"resourceId\", header, \"lastSeq\", \"stateSeq\", \
             \"createdAt\"::text FROM public.mastra_workflow_runs \
             WHERE workflow_name = 'legacy-flow' AND run_id = 'legacy-run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(native.0, "suspended");
        assert!(!native.1.is_empty());
        assert_eq!(native.2.as_deref(), Some("resource-v1"));
        let imported_thread: Option<String> = sqlx::query_scalar(
            "SELECT \"threadId\" FROM public.mastra_workflow_runs \
             WHERE workflow_name = 'legacy-flow' AND run_id = 'legacy-run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(imported_thread.as_deref(), Some("thread-imported"));
        let unrelated: Vec<i32> = sqlx::query_scalar(
            r#"INSERT INTO public.mastra_workflow_runs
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
            "DELETE FROM public.mastra_workflow_runs \
             WHERE workflow_name = 'legacy-flow' AND run_id LIKE 'unrelated-%'",
        )
        .execute(&pool)
        .await?;
        assert_eq!(native.3["requestContext"], json!({"kept": true}));
        assert!(native.3.get("__scarlettNativeProcessor").is_none());
        assert_eq!((native.4, native.5), (3, 3));
        assert!(native.6.starts_with("2024-01-02 03:04:05.123456"));

        let entries: Vec<(i32, String, Option<String>, Option<Value>)> = sqlx::query_as(
            "SELECT seq, kind, step_id, payload FROM public.mastra_workflow_run_entries \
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
async fn native_winner_and_tie_policy_do_not_overwrite_the_wrong_owner()
-> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        setup(&pool).await?;
        for workflow in ["native-wins", "legacy-wins"] {
            insert_legacy(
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
                "INSERT INTO public.mastra_workflow_runs \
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
                "INSERT INTO public.mastra_workflow_run_entries \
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
            "SELECT status, header, \"runToken\" FROM public.mastra_workflow_runs \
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
            "SELECT status, header, \"lastSeq\", \"runToken\" FROM public.mastra_workflow_runs \
             WHERE workflow_name = 'legacy-wins' AND run_id = 'run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(migrated.0, "legacy");
        let archived_native: Value = sqlx::query_scalar(
            "SELECT displaced_native FROM public.mastra_workflow_v1_retired \
             WHERE source_schema = 'legacy' AND workflow_name = 'legacy-wins' AND run_id = 'run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(archived_native["run"]["runToken"], "stable-native-token");
        assert_eq!(archived_native["entries"][0]["step_id"], "native-step");
        assert_ne!(migrated.3, "stable-native-token");
        assert_eq!(migrated.2, 1);
        let native_entries: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.mastra_workflow_run_entries \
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
        insert_public_legacy(
            &pool,
            "legacy-winner",
            "run",
            json!({"status":"success","context":{"step":{"ok":true}}}),
            "2024-01-01 00:00:00",
        )
        .await?;
        insert_public_legacy(
            &pool,
            "native-winner",
            "run",
            json!({"status":"success","context":{"legacy":{"kept":true}}}),
            "2024-01-01 00:00:00",
        )
        .await?;
        sqlx::query(
            "INSERT INTO public.mastra_workflow_runs \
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
            "INSERT INTO public.mastra_workflow_run_entries \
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
        let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM public.mastra_workflow_snapshot")
            .fetch_one(&pool)
            .await?;
        assert_eq!(remaining, 0);
        let legacy_archive: Value = sqlx::query_scalar(
            "SELECT displaced_native FROM public.mastra_workflow_v1_retired \
             WHERE source_schema = 'public' AND workflow_name = 'legacy-winner' AND run_id = 'run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(legacy_archive["run"]["runToken"], "native-old-token");
        assert_eq!(legacy_archive["entries"][0]["step_id"], "native-step");
        let native_loser: String = sqlx::query_scalar(
            "SELECT snapshot_text FROM public.mastra_workflow_v1_retired \
             WHERE source_schema = 'public' AND workflow_name = 'native-winner' AND run_id = 'run'",
        )
        .fetch_one(&pool)
        .await?;
        assert!(native_loser.contains("\"legacy\": {\"kept\": true}"));
        sqlx::query("DELETE FROM public.mastra_workflow_runs WHERE workflow_name = 'native-winner' AND run_id = 'run'")
            .execute(&pool)
            .await?;
        assert_eq!(
            import_workflow_history_v1_page(&pool, NonZeroU32::new(1).ok_or("nonzero")?).await?,
            WorkflowHistoryImportPage::Complete,
        );
        let resurrected: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.mastra_workflow_runs WHERE workflow_name = 'native-winner' AND run_id = 'run'",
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
async fn page_cutover_stops_and_retains_ambiguous_active_and_nonterminal_source()
-> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        setup(&pool).await?;
        insert_public_legacy(&pool, "active", "run", json!({"status":"success"}), "2024-01-01 00:00:00").await?;
        claim_run_ownership(&pool, "run", "active-page-owner", 60_000, false, None).await?;
        assert!(matches!(
            import_workflow_history_v1_page(&pool, NonZeroU32::new(1).ok_or("nonzero")?).await,
            Err(WorkflowHistoryImportError::ActiveOwner { .. })
        ));
        let retained: i64 = sqlx::query_scalar("SELECT count(*) FROM public.mastra_workflow_snapshot WHERE workflow_name = 'active'")
            .fetch_one(&pool)
            .await?;
        assert_eq!(retained, 1);
        sqlx::query("DELETE FROM public.mastra_workflow_snapshot WHERE workflow_name = 'active'")
            .execute(&pool)
            .await?;
        sqlx::query("DELETE FROM public.mastra_workflow_run_owners WHERE \"runId\" = 'run'")
            .execute(&pool)
            .await?;

        insert_public_legacy(&pool, "nonterminal-v1", "run", json!({"status":"running"}), "2024-01-01 00:00:00").await?;
        assert!(matches!(
            import_workflow_history_v1_page(&pool, NonZeroU32::new(1).ok_or("nonzero")?).await,
            Err(WorkflowHistoryImportError::NonTerminalStatus { .. })
        ));
        let retained: i64 = sqlx::query_scalar("SELECT count(*) FROM public.mastra_workflow_snapshot WHERE workflow_name = 'nonterminal-v1'")
            .fetch_one(&pool)
            .await?;
        assert_eq!(retained, 1);
        sqlx::query("DELETE FROM public.mastra_workflow_snapshot WHERE workflow_name = 'nonterminal-v1'")
            .execute(&pool)
            .await?;

        sqlx::query("ALTER TABLE public.mastra_workflow_snapshot DROP CONSTRAINT public_mastra_workflow_snapshot_workflow_name_run_id_key")
            .execute(&pool)
            .await?;
        insert_public_legacy(&pool, "ambiguous", "run", json!({"status":"success"}), "2024-01-01 00:00:00").await?;
        insert_public_legacy(&pool, "ambiguous", "run", json!({"status":"success"}), "2024-01-02 00:00:00").await?;
        assert!(matches!(
            import_workflow_history_v1_page(&pool, NonZeroU32::new(1).ok_or("nonzero")?).await,
            Err(WorkflowHistoryImportError::AmbiguousRunKey { .. })
        ));
        let retained: i64 = sqlx::query_scalar("SELECT count(*) FROM public.mastra_workflow_snapshot WHERE workflow_name = 'ambiguous'")
            .fetch_one(&pool)
            .await?;
        assert_eq!(retained, 2);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn expired_owner_fenced_writers_follow_import_lock_order() -> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        setup(&pool).await?;
        run_expired_owner_lock_order_case(&pool, "fenced-delete-order", "fenced-delete-run", false)
            .await?;
        run_expired_owner_lock_order_case(
            &pool,
            "fenced-snapshot-order",
            "fenced-snapshot-run",
            true,
        )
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
        insert_legacy(
            &pool,
            "active",
            "active-run",
            json!({"status":"legacy"}),
            "2024-01-01 00:00:00",
        )
        .await?;
        insert_legacy(
            &pool,
            "shared",
            "shared-run",
            json!({"status":"legacy"}),
            "2024-01-01 00:00:00",
        )
        .await?;
        insert_legacy(
            &pool,
            "expired",
            "expired-run",
            json!({"status":"legacy"}),
            "2024-01-01 00:00:00",
        )
        .await?;
        sqlx::query(
            r#"INSERT INTO public.mastra_workflow_runs
               (workflow_name, run_id, status, header, "lastSeq", "startStateSeq",
                "stateShared", "stateSeq", "statePatchCount", "statePatchBytes",
                "runToken", "createdAt", "updatedAt")
               VALUES ('shared-base', 'shared-base-run', 'native', '{}', 1, 0, false, 0, 0, 0,
                       'shared-base-token', '2024-01-01', '2024-01-01')"#,
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO public.mastra_workflow_run_entries
               (workflow_name, run_id, seq, kind, payload)
               VALUES ('shared-base', 'shared-base-run', 1, 'state', '{"ok":true}')"#,
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO public.mastra_workflow_run_entries
               (workflow_name, run_id, seq, kind, payload)
               VALUES ('shared-child', 'shared-child-run', 1, 'state-base',
                       '{"workflowName":"shared-base","runId":"shared-base-run","seq":1}')"#,
        )
        .execute(&pool)
        .await?;
        insert_legacy(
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
            "INSERT INTO public.mastra_workflow_runs \
             (workflow_name, run_id, status, header, \"lastSeq\", \"startStateSeq\", \
              \"stateShared\", \"stateSeq\", \"statePatchCount\", \"statePatchBytes\", \
              \"runToken\", \"createdAt\", \"updatedAt\") \
             VALUES ('shared', 'shared-run', 'native', '{}', 0, 0, false, 0, 0, 0, \
                     'shared-native', '2024-01-01', '2024-01-01')",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO public.mastra_workflow_run_entries \
             (workflow_name, run_id, seq, kind, payload) \
             VALUES ('shared-child', 'child', 1, 'state-base', \
                     '{\"workflowName\":\"shared\",\"runId\":\"shared-run\",\"seq\":0}')",
        )
        .execute(&pool)
        .await?;
        assert_eq!(
            import_workflow_history_v1(&pool, "legacy", "shared", "shared-run").await?,
            WorkflowHistoryImportOutcome::LegacyWinnerBlockedBySharedState,
        );
        assert_eq!(
            import_workflow_history_v1(&pool, "legacy", "shared-base", "shared-base-run").await?,
            WorkflowHistoryImportOutcome::LegacyWinnerBlockedBySharedState,
        );
        let unchanged: (Value, String) = sqlx::query_as(
            "SELECT header, \"runToken\" FROM public.mastra_workflow_runs \
             WHERE workflow_name = 'shared' AND run_id = 'shared-run'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(unchanged, (json!({}), "shared-native".to_owned()));
        let legacy_run_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.mastra_workflow_runs WHERE workflow_name = 'active'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(legacy_run_count, 0);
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

        // Imported valid suspended run: the legacy snapshot carries the thread id, so the
        // import binds runs."threadId" = 'thread-budget-valid'.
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
            r#"INSERT INTO legacy.mastra_workflow_snapshot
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

        // Imported suspended run without any thread id: the import binds
        // runs."threadId" = NULL, the class that used to fail the whole listing.
        let threadless_snapshot = json!({
            "status": "suspended",
            "context": {
                "input": {"status": "success", "agentId": "budget-agent"},
                "step": {"status": "suspended", "suspendPayload": {"token": 3}}
            }
        });
        sqlx::query(
            r#"INSERT INTO legacy.mastra_workflow_snapshot
               (workflow_name, run_id, "resourceId", snapshot, "createdAt", "updatedAt")
               VALUES ('threadless-budget', 'budget-threadless-imported', 'resource-budget', $1,
                       '2024-01-02 00:00:00', '2024-01-02 00:00:00')"#,
        )
        .bind(sqlx::types::Json(threadless_snapshot))
        .execute(&pool)
        .await?;
        assert!(matches!(
            import_workflow_history_v1(&pool, "legacy", "threadless-budget", "budget-threadless-imported")
                .await?,
            WorkflowHistoryImportOutcome::Imported { .. },
        ));

        // 500 directly inserted suspended runs sharing the imported valid row's resource
        // scope: 499 with NULL threadId and one with an empty-string threadId.
        let bulk = sqlx::query(
            r#"INSERT INTO public.mastra_workflow_runs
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

        // Scoped workflow: one imported threadless run and one imported valid run.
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
            r#"INSERT INTO legacy.mastra_workflow_snapshot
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
        let scoped_threadless = json!({
            "status": "suspended",
            "context": {
                "input": {"status": "success", "agentId": "scoped-agent"},
                "step": {"status": "suspended", "suspendPayload": {"token": 9}}
            }
        });
        sqlx::query(
            r#"INSERT INTO legacy.mastra_workflow_snapshot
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

        // Unfiltered listing across both workflows: threadless rows (NULL and empty
        // threadId) are excluded before the budget check, imported valid rows survive.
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

        // Budget proof: 502 suspended runs share one resource scope, so the row budget
        // would fail the whole listing without the exclusion; only the imported valid
        // row is eligible.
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

        // Selected-thread path: the scoped valid row is preserved and the imported
        // threadless row never reaches decoding.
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

        // A thread scope whose only member is threadless returns empty instead of
        // failing the listing with a protocol error.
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
