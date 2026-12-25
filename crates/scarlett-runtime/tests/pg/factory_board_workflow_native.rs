use scarlett_core::board_workflow::RunStore;
use std::{
    error::Error,
    future::Future,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use scarlett_core::contracts::factory_board_run::{
    CardRunState, FACTORY_BOARD_WORKFLOW_ID, RunState, board_run_id,
};
use scarlett_runtime::pg::{
    factory_board_workflow::{FactoryBoardWorkflow, FactoryBoardWorkflowError, WorkflowRunStore},
    workflow_history_import::{WorkflowHistoryImportOutcome, import_workflow_history_v1},
    workflow_owner_leases::{claim_run_ownership, release_run_ownership},
    workflow_schema::initialize_public_workflow_schema,
};
use serde_json::{Value, json};
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use tokio::sync::{Notify, Semaphore};

type TestResult = Result<(), Box<dyn Error>>;

static NEXT_DATABASE: AtomicU64 = AtomicU64::new(0);

async fn with_private_database<F, Fut>(body: F) -> TestResult
where
    F: FnOnce(PgPool) -> Fut,
    Fut: Future<Output = TestResult>,
{
    if std::env::var("SCARLETT_PG_TEST_DISPOSABLE")?.as_str() != "yes" {
        return Err("SCARLETT_PG_TEST_DISPOSABLE must be yes".into());
    }
    let socket_dir = std::env::var("SCARLETT_PG_TEST_SOCKET_DIR")?;
    let path = Path::new(&socket_dir);
    if !path.is_absolute() || !path.is_dir() {
        return Err("SCARLETT_PG_TEST_SOCKET_DIR must be an existing absolute PostgreSQL Unix socket directory".into());
    }
    let username = std::env::var("SCARLETT_PG_TEST_USER")?;
    let password = std::env::var("SCARLETT_PG_TEST_PASSWORD")?;
    let options = PgConnectOptions::new()
        .host(&socket_dir)
        .username(&username)
        .password(&password);
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(options.clone().database("postgres"))
        .await?;
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let sequence = NEXT_DATABASE.fetch_add(1, Ordering::Relaxed);
    let database = format!("board_native_{}_{}_{}", std::process::id(), nonce, sequence);
    sqlx::query(&format!("CREATE DATABASE \"{database}\""))
        .execute(&admin)
        .await?;

    let outcome = async {
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect_with(options.database(&database))
            .await?;
        let result = body(pool.clone()).await;
        pool.close().await;
        result
    }
    .await;
    let cleanup = sqlx::query(&format!(
        "DROP DATABASE IF EXISTS \"{database}\" WITH (FORCE)"
    ))
    .execute(&admin)
    .await
    .map(|_| ())
    .map_err(|error| -> Box<dyn Error> { Box::new(error) });
    admin.close().await;
    match (outcome, cleanup) {
        (Err(error), _) => Err(error),
        (Ok(()), Err(error)) => Err(error),
        (Ok(()), Ok(())) => Ok(()),
    }
}

fn board_state(phase: &str, state: CardRunState) -> RunState {
    RunState {
        state: Some(state),
        phase: Some(phase.to_owned()),
        board: Some("work".to_owned()),
        probes: Some(2),
        ..RunState::default()
    }
}

async fn count_rows(
    pool: &PgPool,
    table: &str,
    workflow: &str,
    run_id: &str,
) -> Result<i64, sqlx::Error> {
    let query =
        format!("SELECT count(*) FROM public.{table} WHERE workflow_name = $1 AND run_id = $2");
    sqlx::query_scalar(&query)
        .bind(workflow)
        .bind(run_id)
        .fetch_one(pool)
        .await
}

async fn forbid_older_snapshot_writes(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(
        r#"
        CREATE FUNCTION public.reject_factory_board_v1_write() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            RAISE EXCEPTION 'factory board V1 snapshot writes are forbidden in this test';
        END;
        $$;
        CREATE TRIGGER reject_factory_board_v1_write
            BEFORE INSERT OR UPDATE OR DELETE ON public.scarlett_workflow_snapshot
            FOR EACH ROW EXECUTE FUNCTION public.reject_factory_board_v1_write();
        "#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn assert_no_v1_row(pool: &PgPool, run_id: &str) -> TestResult {
    assert_eq!(
        count_rows(
            pool,
            "scarlett_workflow_snapshot",
            FACTORY_BOARD_WORKFLOW_ID,
            run_id
        )
        .await?,
        0
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires SCARLETT_PG_TEST_DISPOSABLE=yes and SCARLETT_PG_TEST_SOCKET_DIR for a private PostgreSQL Unix socket"]
async fn native_board_start_reload_competing_owner_resume_and_delete_use_v2_only() -> TestResult {
    with_private_database(|pool| async move {
        initialize_public_workflow_schema(&pool).await?;
        forbid_older_snapshot_writes(&pool).await?;
        let item = "native-board-lifecycle";
        let run_id = board_run_id(item);
        let input = board_state("execute", CardRunState::Running);
        let clock = std::cell::Cell::new(1_800_000_000_000u64);
        let now = || {
            let value = clock.get();
            clock.set(value + 1);
            value
        };
        let workflow = FactoryBoardWorkflow::new(&pool);
        let started = workflow
            .start_if_missing(item, "board-owner-start", &input, now)
            .await?;
        assert_eq!(started["runId"], run_id);
        assert_eq!(started["status"], "suspended");
        let header: Value = sqlx::query_scalar(
            "SELECT header FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
        )
        .bind(FACTORY_BOARD_WORKFLOW_ID)
        .bind(&run_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(header["runId"], run_id);
        assert_eq!(header["status"], "suspended");
        assert_eq!(started.pointer("/steps/phase/payload"), Some(&json!(input)));
        assert_eq!(
            count_rows(
                &pool,
                "scarlett_workflow_runs",
                FACTORY_BOARD_WORKFLOW_ID,
                &run_id
            )
            .await?,
            1
        );
        assert_no_v1_row(&pool, &run_id).await?;
        let reloaded = FactoryBoardWorkflow::new(&pool)
            .load(item)
            .await?
            .ok_or("native board run was not reloadable")?;
        assert_eq!(reloaded["status"], "suspended");
        assert_eq!(reloaded["runId"], run_id);
        assert_eq!(
            reloaded.pointer("/context/phase/payload"),
            Some(&json!(input))
        );
        let persisted: Value = sqlx::query_scalar(
            "SELECT header FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
        )
        .bind(FACTORY_BOARD_WORKFLOW_ID)
        .bind(&run_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(persisted["status"], "suspended");
        assert_eq!(
            count_rows(&pool, "scarlett_workflow_snapshot", FACTORY_BOARD_WORKFLOW_ID, &run_id).await?,
            0
        );

        let live = claim_run_ownership(
            &pool,
            &run_id,
            "exact-live-board-owner",
            60_000,
            false,
            None,
        )
        .await?;
        assert!(live.acquired);
        assert_eq!(
            live.record.as_ref().map(|record| record.owner_id.as_str()),
            Some("exact-live-board-owner")
        );
        assert!(live.record.as_ref().is_some_and(|record| record.live));
        let invoked = std::cell::Cell::new(false);
        let refused = FactoryBoardWorkflow::new(&pool)
            .resume(
                item,
                "board-owner-contender",
                "blocked-input",
                now,
                async |_, _, _, _| {
                    invoked.set(true);
                    Ok(None)
                },
            )
            .await;
        assert!(matches!(refused, Err(FactoryBoardWorkflowError::Contended)));
        assert!(!invoked.get());
        assert_eq!(
            FactoryBoardWorkflow::new(&pool).load(item).await?,
            Some(reloaded)
        );
        assert_no_v1_row(&pool, &run_id).await?;
        let lease = live.record.ok_or("live owner claim had no record")?;
        assert!(release_run_ownership(&pool, &run_id, lease.generation, &lease.owner_id).await?);

        let resumed = board_state("pr-review", CardRunState::AwaitingApproval);
        let applied = std::cell::Cell::new(false);
        let result = FactoryBoardWorkflow::new(&pool)
            .resume(
                item,
                "board-owner-resume",
                "approved-transition-7",
                now,
                async |input_id, work_item_id, current, _| {
                    assert_eq!(input_id, "approved-transition-7");
                    assert_eq!(work_item_id, item);
                    assert_eq!(current, &input);
                    applied.set(true);
                    Ok(Some(resumed.clone()))
                },
            )
            .await?;
        assert!(applied.get());
        assert_eq!(result["status"], "suspended");
        let after_resume = FactoryBoardWorkflow::new(&pool)
            .load(item)
            .await?
            .ok_or("resumed board run was not reloadable")?;
        assert_eq!(
            after_resume.pointer("/context/phase/payload"),
            Some(&json!(resumed))
        );
        assert_eq!(
            after_resume.pointer("/context/phase/metadata/iterationCount"),
            Some(&json!(2))
        );
        let entry_count: i64 = count_rows(
            &pool,
            "scarlett_workflow_run_entries",
            FACTORY_BOARD_WORKFLOW_ID,
            &run_id,
        )
        .await?;
        assert_eq!(entry_count, 3);
        assert_no_v1_row(&pool, &run_id).await?;

        FactoryBoardWorkflow::new(&pool)
            .delete(item, "board-owner-delete")
            .await?;
        assert!(FactoryBoardWorkflow::new(&pool).load(item).await?.is_none());
        assert_eq!(
            count_rows(
                &pool,
                "scarlett_workflow_runs",
                FACTORY_BOARD_WORKFLOW_ID,
                &run_id
            )
            .await?,
            0
        );
        assert_eq!(
            count_rows(
                &pool,
                "scarlett_workflow_run_entries",
                FACTORY_BOARD_WORKFLOW_ID,
                &run_id
            )
            .await?,
            0
        );
        assert_no_v1_row(&pool, &run_id).await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires SCARLETT_PG_TEST_DISPOSABLE=yes and SCARLETT_PG_TEST_SOCKET_DIR for a private PostgreSQL Unix socket"]
async fn workflow_run_store_put_applies_payload_after_a_stale_missing_read() -> TestResult {
    with_private_database(|pool| async move {
        initialize_public_workflow_schema(&pool).await?;
        let item = "native-board-put-race";
        let run_id = board_run_id(item);
        let database: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(&pool)
            .await?;
        let socket_dir = std::env::var("SCARLETT_PG_TEST_SOCKET_DIR")?;
        let username = std::env::var("SCARLETT_PG_TEST_USER")?;
        let password = std::env::var("SCARLETT_PG_TEST_PASSWORD")?;
        let options = PgConnectOptions::new()
            .host(&socket_dir)
            .username(&username)
            .password(&password)
            .database(&database);

        let armed = Arc::new(AtomicBool::new(false));
        let reached = Arc::new(Notify::new());
        let release = Arc::new(Semaphore::new(0));
        let gated_pool = PgPoolOptions::new()
            .max_connections(1)
            .after_release({
                let armed = Arc::clone(&armed);
                let reached = Arc::clone(&reached);
                let release = Arc::clone(&release);
                move |_, _| {
                    let armed = Arc::clone(&armed);
                    let reached = Arc::clone(&reached);
                    let release = Arc::clone(&release);
                    Box::pin(async move {
                        if armed.swap(false, Ordering::SeqCst) {
                            reached.notify_one();
                            let permit = release
                                .acquire()
                                .await
                                .map_err(|_| sqlx::Error::PoolClosed)?;
                            permit.forget();
                        }
                        Ok(true)
                    })
                }
            })
            .connect_with(options)
            .await?;

        armed.store(true, Ordering::SeqCst);
        let attempt_pool = gated_pool.clone();
        let attempt_run_id = run_id.clone();
        let attempt = tokio::spawn(async move {
            let workflow = FactoryBoardWorkflow::new(&attempt_pool);
            let clock = AtomicU64::new(1_800_000_000_000);
            let input_counter = AtomicU64::new(0);
            let store = WorkflowRunStore::new(
                &workflow,
                "native-board-put-contender",
                &clock,
                &input_counter,
            );
            tokio::task::block_in_place(|| {
                store.put(
                    &attempt_run_id,
                    json!(board_state("put", CardRunState::Running)),
                )
            })
        });
        reached.notified().await;

        let initial = board_state("initial", CardRunState::Running);
        FactoryBoardWorkflow::new(&pool)
            .start_if_missing(item, "native-board-put-creator", &initial, || {
                1_800_000_000_000
            })
            .await?;
        release.add_permits(1);
        match attempt.await? {
            Ok(()) => {}
            Err(error) => return Err(error.into()),
        }

        let stored = FactoryBoardWorkflow::new(&pool)
            .load(item)
            .await?
            .ok_or("racing board put did not leave a workflow run")?;
        assert_eq!(
            stored.pointer("/context/phase/payload"),
            Some(&json!(board_state("put", CardRunState::Running)))
        );
        gated_pool.close().await;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires SCARLETT_PG_TEST_DISPOSABLE=yes and SCARLETT_PG_TEST_SOCKET_DIR for a private PostgreSQL Unix socket"]
async fn imported_suspended_board_is_resumed_through_typed_board_api_without_v1_mutation()
-> TestResult {
    with_private_database(|pool| async move {
        initialize_public_workflow_schema(&pool).await?;
        let item = "imported-suspended-board";
        let run_id = board_run_id(item);
        let input = board_state("execute", CardRunState::Running);
        let older_data = json!({
            "runId": run_id,
            "status": "suspended",
            "value": {},
            "context": {
                "input": input,
                "phase": {
                    "status": "suspended",
                    "payload": input,
                    "startedAt": 1_700_000_000_000u64,
                    "suspendedAt": 1_700_000_000_001u64,
                    "suspendPayload": {},
                    "metadata": {"iterationCount": 1}
                }
            },
            "activePaths": [0],
            "activeStepsPath": {},
            "stepExecutionPath": [],
            "serializedStepGraph": [],
            "suspendedPaths": {"phase": [0]},
            "resumeLabels": {},
            "waitingPaths": {},
            "requestContext": {},
            "tracingContext": {},
            "timestamp": 1_700_000_000_001u64
        });
        sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_snapshot
               (workflow_name, run_id, "resourceId", snapshot, "createdAt", "updatedAt")
               VALUES ($1, $2, NULL, $3, '2024-01-01', '2024-01-01')"#,
        )
        .bind(FACTORY_BOARD_WORKFLOW_ID)
        .bind(&run_id)
        .bind(sqlx::types::Json(older_data.clone()))
        .execute(&pool)
        .await?;
        assert_eq!(
            import_workflow_history_v1(&pool, "public", FACTORY_BOARD_WORKFLOW_ID, &run_id).await?,
            WorkflowHistoryImportOutcome::Imported { entries: 3 },
        );
        assert_eq!(
            count_rows(&pool, "scarlett_workflow_runs", FACTORY_BOARD_WORKFLOW_ID, &run_id).await?,
            1
        );
        let imported = FactoryBoardWorkflow::new(&pool)
            .load(item)
            .await?
            .ok_or("suspended imported board did not load from native storage")?;
        assert_eq!(imported.pointer("/context/phase/payload"), Some(&json!(input)));
        assert_eq!(
            count_rows(&pool, "scarlett_workflow_snapshot", FACTORY_BOARD_WORKFLOW_ID, &run_id).await?,
            1
        );
        let older_before: Value = sqlx::query_scalar(
            "SELECT snapshot FROM public.scarlett_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
        )
        .bind(FACTORY_BOARD_WORKFLOW_ID)
        .bind(&run_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(older_before, older_data);
        forbid_older_snapshot_writes(&pool).await?;

        let next = board_state("pr-review", CardRunState::AwaitingApproval);
        let applied = std::cell::Cell::new(false);
        let result = FactoryBoardWorkflow::new(&pool)
            .resume(item, "imported-board-resumer", "typed-transition-12", || 1_800_000_000_000, async |input_id, work_item_id, current, _| {
                assert_eq!(input_id, "typed-transition-12");
                assert_eq!(work_item_id, item);
                assert_eq!(current, &input);
                applied.set(true);
                Ok(Some(next.clone()))
            })
            .await?;
        assert!(applied.get());
        assert_eq!(result["status"], "suspended");
        let reloaded = FactoryBoardWorkflow::new(&pool)
            .load(item)
            .await?
            .ok_or("resumed imported board did not reload")?;
        assert_eq!(reloaded.pointer("/context/phase/payload"), Some(&json!(next)));
        assert_eq!(reloaded.pointer("/context/phase/metadata/iterationCount"), Some(&json!(2)));
        let preserved: Value = sqlx::query_scalar(
            "SELECT snapshot FROM public.scarlett_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
        )
        .bind(FACTORY_BOARD_WORKFLOW_ID)
        .bind(&run_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(preserved, older_before);
        assert_eq!(
            count_rows(&pool, "scarlett_workflow_snapshot", FACTORY_BOARD_WORKFLOW_ID, &run_id).await?,
            1
        );
        Ok(())
    })
    .await
}
