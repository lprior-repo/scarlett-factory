use std::borrow::Cow;
use std::future::pending;

use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_runtime::pg::{
    workflow_lifecycle::{WorkflowRunResourceScope, delete_v2_workflow_run},
    workflow_schema::initialize_public_workflow_schema,
};
use sqlx::error::{DatabaseError, ErrorKind};

use super::*;

#[derive(Debug, Error)]
#[error("injected PostgreSQL failure: {0}")]
struct PgFailure(&'static str);

impl DatabaseError for PgFailure {
    fn message(&self) -> &str {
        "injected PostgreSQL failure"
    }

    fn code(&self) -> Option<Cow<'_, str>> {
        Some(Cow::Borrowed(self.0))
    }

    fn kind(&self) -> ErrorKind {
        ErrorKind::Other
    }

    fn as_error(&self) -> &(dyn std::error::Error + Send + Sync + 'static) {
        self
    }

    fn as_error_mut(&mut self) -> &mut (dyn std::error::Error + Send + Sync + 'static) {
        self
    }

    fn into_error(self: Box<Self>) -> Box<dyn std::error::Error + Send + Sync + 'static> {
        self
    }
}

fn pg_failure(code: &'static str) -> WorkflowHistoryImportError {
    WorkflowHistoryImportError::Database(sqlx::Error::Database(Box::new(PgFailure(code))))
}

fn progress(retired: u32) -> WorkflowHistoryImportPage {
    WorkflowHistoryImportPage::Progress {
        retired: NonZeroU32::new(retired).unwrap(),
    }
}
async fn drain(
    import_page: impl AsyncFnMut(
        NonZeroU32,
    ) -> Result<WorkflowHistoryImportPage, WorkflowHistoryImportError>,
    wall_budget: Duration,
) -> Result<u64, BootImportError> {
    drain_with_completion_check(import_page, async || Ok(false), wall_budget).await
}

#[tokio::test]
async fn fresh_boot_accepts_an_empty_source() {
    let mut page = Some(WorkflowHistoryImportPage::Complete);
    let retired = drain(
        async |_| Ok(page.take().expect("empty source must end the drain")),
        WALL_BUDGET,
    )
    .await
    .unwrap();
    assert_eq!(retired, 0);
}

#[tokio::test]
async fn short_progress_page_does_not_open_the_gate() {
    let mut pages = [
        progress(1),
        progress(32),
        WorkflowHistoryImportPage::Complete,
    ]
    .into_iter();
    let retired = drain(
        async |limit| {
            assert_eq!(limit.get(), 32);
            Ok(pages.next().expect("no work after the empty head"))
        },
        WALL_BUDGET,
    )
    .await
    .unwrap();
    assert_eq!(retired, 33);
    assert!(pages.next().is_none());
}

#[tokio::test]
async fn serialization_and_deadlock_retry_without_double_counting_progress() {
    let mut pages = [
        Ok(progress(2)),
        Err(pg_failure("40001")),
        Err(pg_failure("40P01")),
        Ok(progress(3)),
        Ok(WorkflowHistoryImportPage::Complete),
    ]
    .into_iter();
    let retired = drain(
        async |_| pages.next().expect("unexpected page call"),
        WALL_BUDGET,
    )
    .await
    .unwrap();
    assert_eq!(retired, 5);
    assert!(pages.next().is_none());
}

#[tokio::test]
async fn repeated_deadlocks_fail_closed_after_three_attempts() {
    let mut pages = [
        Err(pg_failure("40P01")),
        Err(pg_failure("40P01")),
        Err(pg_failure("40P01")),
    ]
    .into_iter();
    let error = drain(
        async |_| pages.next().expect("exceeded the retry budget"),
        WALL_BUDGET,
    )
    .await
    .unwrap_err();
    assert!(matches!(error, BootImportError::Page { retired: 0, source } if retryable(&source)));
    assert!(pages.next().is_none());
}

#[tokio::test]
async fn active_and_ambiguous_history_stop_after_confirmed_progress() {
    let blockers = [
        WorkflowHistoryImportError::ActiveOwner {
            run_id: "active".into(),
        },
        WorkflowHistoryImportError::AmbiguousRunKey {
            workflow_name: "workflow".into(),
            run_id: "duplicate".into(),
        },
    ];
    for blocker in blockers {
        let expected = std::mem::discriminant(&blocker);
        let mut pages = [Ok(progress(2)), Err(blocker)].into_iter();
        let error = drain(
            async |_| {
                pages
                    .next()
                    .expect("blocked data must not be retried or skipped")
            },
            WALL_BUDGET,
        )
        .await
        .unwrap_err();
        let BootImportError::Page { retired, source } = error else {
            panic!("expected a blocking page error, got {error:?}");
        };
        assert_eq!(retired, 2);
        assert_eq!(std::mem::discriminant(&source), expected);
    }
}

#[tokio::test]
async fn dropped_connection_requires_restart_to_recheck_the_source() {
    let mut responses = [
        Err(WorkflowHistoryImportError::Database(sqlx::Error::Io(
            std::io::ErrorKind::ConnectionReset.into(),
        ))),
        Ok(WorkflowHistoryImportPage::Complete),
    ]
    .into_iter();
    let mut import = async |_| responses.next().expect("source already empty");
    let error = drain(&mut import, WALL_BUDGET).await.unwrap_err();
    assert!(matches!(
        error,
        BootImportError::Page {
            retired: 0,
            source: WorkflowHistoryImportError::Database(sqlx::Error::Io(error))
        } if error.kind() == std::io::ErrorKind::ConnectionReset
    ));
    assert_eq!(drain(import, WALL_BUDGET).await.unwrap(), 0);
}

#[tokio::test]
async fn boot_drains_more_than_512_older_rows() {
    let mut pages = (0..16)
        .map(|_| progress(32))
        .chain([progress(1), WorkflowHistoryImportPage::Complete]);
    let retired = drain(
        async |limit| {
            assert_eq!(limit.get(), 32);
            Ok(pages.next().expect("unexpected page call"))
        },
        WALL_BUDGET,
    )
    .await
    .unwrap();
    assert_eq!(retired, 513);
    assert!(pages.next().is_none());
}

#[tokio::test]
async fn full_page_budget_fails_closed_and_restart_drains_the_remaining_head() {
    let mut pages = (0..MAX_PAGES)
        .map(|_| progress(32))
        .chain([progress(1), WorkflowHistoryImportPage::Complete]);
    let mut import = async |_| Ok(pages.next().expect("source already empty"));

    let error = drain(&mut import, WALL_BUDGET).await.unwrap_err();
    assert!(matches!(
        error,
        BootImportError::PageBudget { retired: 2048 }
    ));

    let retired = drain(import, WALL_BUDGET).await.unwrap();
    assert_eq!(retired, 1);
    assert!(pages.next().is_none());
}

#[tokio::test]
async fn exact_page_budget_uses_the_bounded_completion_check() {
    let mut page_calls = 0;
    let mut completion_checks = 0;
    let retired = drain_with_completion_check(
        async |limit| {
            assert_eq!(limit, PAGE_SIZE);
            page_calls += 1;
            Ok(progress(PAGE_SIZE.get()))
        },
        async || {
            completion_checks += 1;
            Ok(true)
        },
        WALL_BUDGET,
    )
    .await
    .unwrap();

    assert_eq!(retired, u64::from(PAGE_SIZE.get()) * u64::from(MAX_PAGES));
    assert_eq!(page_calls, MAX_PAGES);
    assert_eq!(completion_checks, 1);
}

#[tokio::test]
async fn expired_deadline_never_admits_a_page() {
    let error = drain(
        async |_| panic!("expired deadline admitted a page"),
        Duration::ZERO,
    )
    .await
    .unwrap_err();
    assert!(matches!(error, BootImportError::Deadline { retired: 0 }));
}

#[tokio::test]
async fn stalled_page_cannot_report_success() {
    let error = drain(async |_| pending().await, Duration::from_millis(10))
        .await
        .unwrap_err();
    assert!(matches!(error, BootImportError::Deadline { retired: 0 }));
}

#[tokio::test(start_paused = true)]
async fn completed_import_at_the_deadline_still_opens_the_gate() {
    let retired = drain(
        async |_| {
            tokio::time::sleep(Duration::from_millis(20)).await;
            Ok(WorkflowHistoryImportPage::Complete)
        },
        Duration::from_millis(20),
    )
    .await
    .unwrap();
    assert_eq!(retired, 0);
}

#[tokio::test(start_paused = true)]
async fn boundary_completion_preserves_confirmed_progress() {
    let mut calls = 0;
    let retired = drain(
        async |_| {
            calls += 1;
            tokio::time::sleep(Duration::from_millis(10)).await;
            Ok(if calls == 1 {
                progress(2)
            } else {
                WorkflowHistoryImportPage::Complete
            })
        },
        Duration::from_millis(20),
    )
    .await
    .unwrap();
    assert_eq!(retired, 2);
    assert_eq!(calls, 2);
}

#[tokio::test]
async fn lock_timeout_contention_retries_the_page_without_double_counting() {
    let mut pages = [
        Err(pg_failure("55P03")),
        Ok(progress(4)),
        Ok(WorkflowHistoryImportPage::Complete),
    ]
    .into_iter();
    let retired = drain(
        async |_| pages.next().expect("unexpected page call"),
        WALL_BUDGET,
    )
    .await
    .unwrap();
    assert_eq!(retired, 4);
    assert!(pages.next().is_none());
}

#[tokio::test]
async fn repeated_lock_timeouts_fail_closed_after_three_attempts() {
    let mut pages = [
        Err(pg_failure("55P03")),
        Err(pg_failure("55P03")),
        Err(pg_failure("55P03")),
    ]
    .into_iter();
    let error = drain(
        async |_| pages.next().expect("exceeded the retry budget"),
        WALL_BUDGET,
    )
    .await
    .unwrap_err();
    assert!(matches!(error, BootImportError::Page { retired: 0, source } if retryable(&source)));
    assert!(pages.next().is_none());
}

async fn seed_boot_source(rows: i32) -> Result<(ReplayDb, PgPool), Box<dyn std::error::Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&db.url()).await?;
    initialize_public_workflow_schema(&pool).await?;
    sqlx::query("ALTER TABLE public.scarlett_workflow_snapshot ALTER COLUMN project_id SET DEFAULT 'project-a'")
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_snapshot
        (workflow_name, run_id, snapshot, "createdAt", "updatedAt")
        SELECT 'boot-budget', 'run-' || lpad(n::text, 3, '0'), '{"status":"success"}', now(), now()
        FROM generate_series(1, $1::integer) AS seed(n)"#,
    )
    .bind(rows)
    .execute(&pool)
    .await?;
    Ok((db, pool))
}

async fn source_rows(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT to_jsonb(s)::text FROM public.scarlett_workflow_snapshot s \
         WHERE workflow_name IN ('native-agent-stream', 'native-agent-generate-approval') \
         ORDER BY workflow_name, run_id",
    )
    .fetch_all(pool)
    .await
}

#[tokio::test]
#[ignore = "requires local initdb and pg_ctl for a private replay database"]
async fn boot_preserves_live_agent_namespaces_and_imports_older_once()
-> Result<(), Box<dyn std::error::Error>> {
    use serde_json::json;

    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&db.url()).await?;
    initialize_public_workflow_schema(&pool).await?;
    sqlx::query("ALTER TABLE public.scarlett_workflow_snapshot ALTER COLUMN project_id SET DEFAULT 'project-a'")
        .execute(&pool)
        .await?;
    sqlx::query(
        "CREATE TABLE public.scarlett_workflow_v1_retired (\
         source_schema text NOT NULL, workflow_name text NOT NULL, run_id text NOT NULL, \
         source_row jsonb, snapshot_text text, displaced_native jsonb, imported boolean NOT NULL DEFAULT false, \
         source_retired boolean NOT NULL DEFAULT false, retired_at timestamptz NOT NULL DEFAULT clock_timestamp(), \
         PRIMARY KEY (source_schema, workflow_name, run_id))",
    )
    .execute(&pool)
    .await?;

    let approval_input = json!({
        "model": "provider/exact-profile-v7",
        "runId": "approval-suspended",
        "messages": [{"role": "user", "content": "preserve this input"}],
        "memory": {"resource": "resource-approval", "thread": {"id": "thread-approval"}},
        "activeTools": [{"name": "approve-release"}],
        "versions": {"protocol": "2026-12"},
        "requireToolApproval": true
    });
    let fixtures = [
        (
            "native-agent-stream",
            "stream-running",
            "resource-stream",
            json!({"agentId":"agent-stream","owner":"owner-stream","status":"running","threadId":"thread-stream","count":3,"bytes":81}),
        ),
        (
            "native-agent-stream",
            "stream-success",
            "resource-stream",
            json!({"agentId":"agent-stream","owner":"owner-stream","status":"success","threadId":"thread-stream","count":4,"bytes":117}),
        ),
        (
            "native-agent-generate-approval",
            "approval-resuming",
            "resource-approval",
            json!({
                "owner":"owner-approval","agentId":"agent-approval","runId":"approval-resuming",
                "input":{ "model":"provider/exact-profile-v7", "runId":"approval-resuming", "messages":[{"role":"user","content":"preserve this input"}], "memory":{"resource":"resource-approval","thread":{"id":"thread-approval"}}, "activeTools":[{"name":"approve-release"}], "versions":{"protocol":"2026-12"}, "requireToolApproval":true },
                "stream":true,"round":2,"wire":{"model":"provider/exact-profile-v7"},
                "response":{"id":"response-resuming"},"calls":[{"toolCallId":"call-resuming","toolName":"approve-release","args":{"release":"v7"},"requiresApproval":true,"approved":null}],
                "text":"","positions":[0],"protected":["approve-release"],"status":"resuming","claim":"claim-resuming"
            }),
        ),
        (
            "native-agent-generate-approval",
            "approval-suspended",
            "resource-approval",
            json!({
                "owner":"owner-approval","agentId":"agent-approval","runId":"approval-suspended",
                "input":approval_input,
                "stream":true,"round":3,"wire":{"model":"provider/exact-profile-v7","profile":"exact-profile-v7"},
                "response":{"id":"response-suspended"},"calls":[{"toolCallId":"call-suspended","toolName":"approve-release","args":{"release":"v7"},"requiresApproval":true,"approved":null}],
                "text":"approval pending","positions":[0],"protected":["approve-release"],"status":"suspended","claim":null
            }),
        ),
        (
            "native-agent-stream",
            "stream-reappeared",
            "resource-stream",
            json!({"agentId":"agent-stream","owner":"owner-stream","status":"running","threadId":"thread-stream","count":8,"bytes":241}),
        ),
    ];
    for (workflow_name, run_id, resource_id, snapshot) in fixtures {
        sqlx::query(
            "INSERT INTO public.scarlett_workflow_snapshot \
             (workflow_name, run_id, \"resourceId\", snapshot, \"createdAt\", \"updatedAt\") \
             VALUES ($1, $2, $3, $4, now(), now())",
        )
        .bind(workflow_name)
        .bind(run_id)
        .bind(resource_id)
        .bind(snapshot)
        .execute(&pool)
        .await?;
    }
    let older_snapshot = json!({
        "status":"success",
        "profile":{"name":"legacy-profile-exact","options":{"temperature":0.2}},
        "value":{"result":"legacy result"}
    });
    sqlx::query(
        "INSERT INTO public.scarlett_workflow_snapshot \
         (workflow_name, run_id, snapshot, \"createdAt\", \"updatedAt\") \
         VALUES ('agentic-loop', 'legacy-terminal', $1, now(), now()), \
                ('native-agent-stream-custom', 'legacy-looking-name', $1, now(), now())",
    )
    .bind(&older_snapshot)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO public.scarlett_workflow_v1_retired \
         (source_schema, workflow_name, run_id, source_row, snapshot_text, imported, source_retired) \
         VALUES ('public', 'native-agent-stream', 'stream-reappeared', '{}'::jsonb, '{}', true, true)",
    )
    .execute(&pool)
    .await?;

    let before = source_rows(&pool).await?;
    assert_eq!(before.len(), 5);
    assert_eq!(complete(&pool).await?, 2);
    assert!(
        source_is_empty(&pool).await?,
        "remaining source rows are live agent snapshots"
    );
    assert_eq!(source_rows(&pool).await?, before);
    let (older_source, older_native, archived): (bool, bool, i64) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM public.scarlett_workflow_snapshot \
                        WHERE workflow_name = 'agentic-loop' AND run_id = 'legacy-terminal'), \
                EXISTS (SELECT 1 FROM public.scarlett_workflow_runs \
                        WHERE workflow_name = 'agentic-loop' AND run_id = 'legacy-terminal' AND status = 'success'), \
                (SELECT count(*) FROM public.scarlett_workflow_v1_retired \
                 WHERE source_schema = 'public' AND imported AND source_retired \
                   AND (workflow_name, run_id) IN (('agentic-loop', 'legacy-terminal'), \
                                                   ('native-agent-stream-custom', 'legacy-looking-name')))",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((older_source, older_native, archived), (false, true, 2));
    let custom_imported: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.scarlett_workflow_runs \
         WHERE workflow_name = 'native-agent-stream-custom' \
           AND run_id = 'legacy-looking-name' AND status = 'success')",
    )
    .fetch_one(&pool)
    .await?;
    assert!(
        custom_imported,
        "an unregistered native-looking name is legacy history"
    );
    let archived_snapshot: String = sqlx::query_scalar(
        "SELECT snapshot_text FROM public.scarlett_workflow_v1_retired \
         WHERE source_schema = 'public' AND workflow_name = 'agentic-loop' AND run_id = 'legacy-terminal'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&archived_snapshot)?,
        older_snapshot
    );
    pool.close().await;

    let pool = PgPool::connect(&db.url()).await?;
    assert_eq!(complete(&pool).await?, 0);
    assert_eq!(source_rows(&pool).await?, before);
    assert!(source_is_empty(&pool).await?);
    let archived_again: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_v1_retired \
         WHERE source_schema = 'public' AND imported AND source_retired \
           AND (workflow_name, run_id) IN (('agentic-loop', 'legacy-terminal'), \
                                           ('native-agent-stream-custom', 'legacy-looking-name'))",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(archived_again, 2);
    let reappeared: String = sqlx::query_scalar(
        "SELECT snapshot->>'status' FROM public.scarlett_workflow_snapshot \
         WHERE workflow_name = 'native-agent-stream' AND run_id = 'stream-reappeared'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(reappeared, "running");
    pool.close().await;
    db.stop().await?;
    Ok(())
}

async fn boot_source_and_native_counts(pool: &PgPool) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM public.scarlett_workflow_snapshot),
                (SELECT count(*) FROM public.scarlett_workflow_runs
                 WHERE workflow_name = 'boot-budget' AND status = 'success')",
    )
    .fetch_one(pool)
    .await
}

#[tokio::test]
#[ignore = "requires local initdb and pg_ctl for a private replay database"]
async fn postgres_boot_accepts_exactly_512_source_rows() -> Result<(), Box<dyn std::error::Error>> {
    let (db, pool) = seed_boot_source(512).await?;

    assert_eq!(complete(&pool).await?, 512);
    assert_eq!(boot_source_and_native_counts(&pool).await?, (0, 512));

    pool.close().await;
    db.stop().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires local initdb and pg_ctl for a private replay database"]
async fn postgres_boot_drains_513_source_rows_in_one_start()
-> Result<(), Box<dyn std::error::Error>> {
    let (db, pool) = seed_boot_source(513).await?;
    assert_eq!(complete(&pool).await?, 513);
    assert_eq!(boot_source_and_native_counts(&pool).await?, (0, 513));

    pool.close().await;
    db.stop().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires local initdb and pg_ctl for a private replay database"]
async fn native_delete_stays_deleted_on_next_boot() -> Result<(), Box<dyn std::error::Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&db.url()).await?;
    initialize_public_workflow_schema(&pool).await?;
    sqlx::query("ALTER TABLE public.scarlett_workflow_snapshot ALTER COLUMN project_id SET DEFAULT 'project-a'")
        .execute(&pool)
        .await?;
    db.apply(
        r#"INSERT INTO public.scarlett_workflow_snapshot
        (workflow_name, run_id, snapshot, "createdAt", "updatedAt")
        VALUES ('history-proof', 'legacy-run', '{"status":"success"}', now(), now())"#,
    )
    .await?;

    assert_eq!(complete(&pool).await?, 1);
    let status: String = sqlx::query_scalar(
        "SELECT status FROM public.scarlett_workflow_runs WHERE workflow_name = 'history-proof' AND run_id = 'legacy-run'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "success");
    assert!(
        delete_v2_workflow_run(
            &pool,
            "history-proof",
            "legacy-run",
            WorkflowRunResourceScope::Unscoped,
        )
        .await?
    );
    pool.close().await;

    let pool = PgPool::connect(&db.url()).await?;
    assert_eq!(complete(&pool).await?, 0);
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.scarlett_workflow_runs WHERE workflow_name = 'history-proof' AND run_id = 'legacy-run')",
    )
    .fetch_one(&pool)
    .await?;
    assert!(!exists, "next boot resurrected a deleted native run");
    pool.close().await;
    db.stop().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires local initdb and pg_ctl for a private replay database"]
async fn boot_skips_without_retiring_running_source() -> Result<(), Box<dyn std::error::Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&db.url()).await?;
    initialize_public_workflow_schema(&pool).await?;
    sqlx::query("ALTER TABLE public.scarlett_workflow_snapshot ALTER COLUMN project_id SET DEFAULT 'project-a'")
        .execute(&pool)
        .await?;
    db.apply(
        r#"INSERT INTO public.scarlett_workflow_snapshot
        (workflow_name, run_id, snapshot, "createdAt", "updatedAt")
        VALUES ('history-proof', 'running', '{"status":"running"}', now(), now())"#,
    )
    .await?;
    assert_eq!(complete(&pool).await?, 0);
    assert_eq!(complete(&pool).await?, 0);
    let skipped: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_v1_retired WHERE skip_reason IS NOT NULL",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(skipped, 1);
    let (source, native): (Option<String>, i64) = sqlx::query_as(
        "SELECT (SELECT snapshot ->> 'status' FROM public.scarlett_workflow_snapshot
                 WHERE workflow_name = 'history-proof' AND run_id = 'running'),
                (SELECT count(*) FROM public.scarlett_workflow_runs)",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((source.as_deref(), native), (Some("running"), 0));
    pool.close().await;
    db.stop().await?;
    Ok(())
}
