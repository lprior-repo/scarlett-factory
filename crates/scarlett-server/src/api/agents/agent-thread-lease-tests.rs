use super::{
    HeldLease, LeaseError, acquire, acquire_scoped, acquire_scoped_in, renew_in, request_abort,
    request_abort_run, request_abort_run_scoped, request_abort_scoped, tracked_fence,
};
use replay_db_rs::{ReplayDb, ToolPaths};
use sqlx::PgPool;
use std::error::Error;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

const AGENT: &str = "code";
const ORG: &str = "lease-org";
const OTHER_ORG: &str = "other-lease-org";

async fn fixture() -> TestResult<(ReplayDb, PgPool)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&db.url()).await?;
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/0482-agent-thread-leases.sql"
    ))
    .execute(&pool)
    .await?;
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS public.scarlett_threads (\
             id text PRIMARY KEY, org_id text, project_id uuid)",
    )
    .execute(&pool)
    .await?;
    sqlx::raw_sql(
        r#"CREATE TABLE public.scarlett_workflow_snapshot (
            workflow_name text NOT NULL,
            run_id text NOT NULL,
            "resourceId" text,
            snapshot jsonb NOT NULL,
            "createdAt" timestamp without time zone NOT NULL,
            "updatedAt" timestamp without time zone NOT NULL,
            "createdAtZ" timestamptz DEFAULT now(),
            "updatedAtZ" timestamptz DEFAULT now(),
            UNIQUE (workflow_name, run_id)
        )"#,
    )
    .execute(&pool)
    .await?;
    Ok((db, pool))
}

async fn seed_thread(pool: &PgPool, thread_id: &str, org_id: &str, project_id: Uuid) -> TestResult {
    sqlx::query(
        "INSERT INTO public.scarlett_threads (id, org_id, project_id) VALUES ($1,$2,$3) \
             ON CONFLICT (id) DO UPDATE SET org_id=EXCLUDED.org_id, project_id=EXCLUDED.project_id",
    )
    .bind(thread_id)
    .bind(org_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn transactional_scoped_acquire_rolls_back_with_its_snapshot() -> TestResult {
    let (_db, pool) = fixture().await?;
    let project_id = Uuid::new_v4();
    let mut transaction = pool.begin().await?;
    let lease = acquire_scoped_in(
        &pool,
        &mut transaction,
        (ORG, project_id),
        AGENT,
        Some("local"),
        "transactional-thread",
        "transactional-run",
    )
    .await
    .map_err(|_| "transactional lease acquisition failed")?;
    let held = HeldLease::track(lease, None);
    assert!(tracked_fence(&held.lease).is_some());
    transaction.rollback().await?;
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.scarlett_agent_thread_leases WHERE thread_id=$1",
    )
    .bind("transactional-thread")
    .fetch_one(&pool)
    .await?;
    assert_eq!(count, 0);
    Ok(())
}

#[tokio::test]
async fn renewal_extends_a_live_lease() -> TestResult {
    let (_db, pool) = fixture().await?;
    let lease = acquire_scoped(
        &pool,
        Some((ORG, Uuid::new_v4())),
        AGENT,
        Some("local"),
        "renewed-thread",
        "renewed-run",
    )
    .await
    .map_err(|_| "scoped lease acquisition failed")?;
    let expiry = "SELECT expires_at FROM public.scarlett_agent_thread_leases WHERE thread_id=$1";
    let before: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(expiry)
        .bind("renewed-thread")
        .fetch_one(&pool)
        .await?;
    let mut transaction = pool.begin().await?;
    renew_in(&mut transaction, &lease).await?;
    transaction.commit().await?;
    let after: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(expiry)
        .bind("renewed-thread")
        .fetch_one(&pool)
        .await?;
    assert!(after > before, "{after} must be later than {before}");
    Ok(())
}

#[tokio::test]
async fn scoped_acquire_stamps_run_org_and_project_on_lease_row() -> TestResult {
    let (_db, pool) = fixture().await?;
    let project_id = Uuid::new_v4();
    seed_thread(&pool, "scoped-thread", ORG, project_id).await?;
    let _lease = acquire_scoped(
        &pool,
        Some((ORG, project_id)),
        AGENT,
        Some("local"),
        "scoped-thread",
        "scoped-run",
    )
    .await
    .map_err(|_| "scoped lease acquisition failed")?;
    let row: (Option<String>, Option<Uuid>) = sqlx::query_as(
        "SELECT org_id, project_id FROM public.scarlett_agent_thread_leases \
             WHERE agent_id=$1 AND thread_id=$2 AND run_id=$3",
    )
    .bind(AGENT)
    .bind("scoped-thread")
    .bind("scoped-run")
    .fetch_one(&pool)
    .await?;
    assert_eq!(row, (Some(ORG.to_owned()), Some(project_id)));
    Ok(())
}

#[tokio::test]
async fn same_thread_id_in_two_projects_holds_independent_leases() -> TestResult {
    let (_db, pool) = fixture().await?;
    let first_project = Uuid::new_v4();
    let second_project = Uuid::new_v4();
    seed_thread(&pool, "shared-id", ORG, first_project).await?;
    let _first = acquire_scoped(
        &pool,
        Some((ORG, first_project)),
        AGENT,
        Some("local"),
        "shared-id",
        "first-run",
    )
    .await
    .map_err(|_| "first scoped lease acquisition failed")?;
    let _second = acquire_scoped(
        &pool,
        Some((ORG, second_project)),
        AGENT,
        Some("local"),
        "shared-id",
        "second-run",
    )
    .await
    .map_err(|_| "second project lease was blocked by the first")?;
    let unscoped = acquire(&pool, AGENT, Some("local"), "shared-id", "third-run").await;
    assert!(matches!(unscoped, Err(LeaseError::Conflict)));
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.scarlett_agent_thread_leases WHERE thread_id=$1",
    )
    .bind("shared-id")
    .fetch_one(&pool)
    .await?;
    assert_eq!(count, 2);
    Ok(())
}

#[tokio::test]
async fn scoped_abort_does_not_need_or_fall_back_to_a_thread_row() -> TestResult {
    let (_db, pool) = fixture().await?;
    let first_project = Uuid::new_v4();
    let second_project = Uuid::new_v4();
    let _first = acquire_scoped(
        &pool,
        Some((ORG, first_project)),
        AGENT,
        Some("local"),
        "scoped-abort-shared",
        "scoped-abort-first",
    )
    .await
    .map_err(|_| "first scoped lease acquisition failed")?;
    let _second = acquire_scoped(
        &pool,
        Some((ORG, second_project)),
        AGENT,
        Some("local"),
        "scoped-abort-shared",
        "scoped-abort-second",
    )
    .await
    .map_err(|_| "second scoped lease acquisition failed")?;
    let flagged = request_abort_scoped(
        &pool,
        (ORG, first_project),
        AGENT,
        Some("local"),
        "scoped-abort-shared",
        Some("scoped-abort-first"),
    )
    .await?;
    assert!(flagged);
    let rows: Vec<(String, bool)> = sqlx::query_as(
        "SELECT run_id, abort_requested FROM public.scarlett_agent_thread_leases \
             WHERE thread_id='scoped-abort-shared' ORDER BY run_id",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        rows,
        vec![
            ("scoped-abort-first".to_owned(), true),
            ("scoped-abort-second".to_owned(), false),
        ]
    );
    let foreign = request_abort_scoped(
        &pool,
        (OTHER_ORG, first_project),
        AGENT,
        Some("local"),
        "scoped-abort-shared",
        Some("scoped-abort-first"),
    )
    .await?;
    assert!(!foreign);
    Ok(())
}

#[tokio::test]
async fn legacy_abort_resolves_unique_scoped_lease_without_thread_or_snapshot() -> TestResult {
    let (_db, pool) = fixture().await?;
    let project_id = Uuid::new_v4();
    acquire_scoped(
        &pool,
        Some((ORG, project_id)),
        AGENT,
        Some("local"),
        "legacy-scoped-thread",
        "legacy-scoped-run",
    )
    .await
    .map_err(|_| "scoped lease acquisition failed")?;
    assert!(request_abort(
        &pool,
        AGENT,
        Some("local"),
        "legacy-scoped-thread",
        Some("legacy-scoped-run"),
    )
    .await?);
    assert!(!request_abort_run(&pool, AGENT, "legacy-scoped-run").await?);
    Ok(())
}

#[tokio::test]
async fn legacy_abort_rejects_ambiguous_scoped_leases() -> TestResult {
    let (_db, pool) = fixture().await?;
    for run_id in ["legacy-ambiguous-first", "legacy-ambiguous-second"] {
        acquire_scoped(
            &pool,
            Some((ORG, Uuid::new_v4())),
            AGENT,
            Some("local"),
            "legacy-ambiguous-thread",
            run_id,
        )
        .await
        .map_err(|_| "scoped lease acquisition failed")?;
    }
    assert!(
        request_abort(&pool, AGENT, Some("local"), "legacy-ambiguous-thread", None)
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn scoped_run_abort_flags_only_the_callers_project_run() -> TestResult {
    let (_db, pool) = fixture().await?;
    let first_project = Uuid::new_v4();
    let second_project = Uuid::new_v4();
    let _first = acquire_scoped(
        &pool,
        Some((ORG, first_project)),
        AGENT,
        Some("local"),
        "scoped-run-abort-first-thread",
        "scoped-shared-run",
    )
    .await
    .map_err(|_| "first scoped lease acquisition failed")?;
    let _second = acquire_scoped(
        &pool,
        Some((ORG, second_project)),
        AGENT,
        Some("local"),
        "scoped-run-abort-second-thread",
        "scoped-shared-run",
    )
    .await
    .map_err(|_| "second scoped lease acquisition failed")?;
    let flagged =
        request_abort_run_scoped(&pool, (ORG, first_project), AGENT, "scoped-shared-run").await?;
    assert!(flagged);
    let rows: Vec<(String, bool)> = sqlx::query_as(
        "SELECT thread_id, abort_requested FROM public.scarlett_agent_thread_leases \
             WHERE run_id='scoped-shared-run' ORDER BY thread_id",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        rows,
        vec![
            ("scoped-run-abort-first-thread".to_owned(), true),
            ("scoped-run-abort-second-thread".to_owned(), false),
        ]
    );
    let foreign = request_abort_run_scoped(
        &pool,
        (OTHER_ORG, first_project),
        AGENT,
        "scoped-shared-run",
    )
    .await?;
    assert!(!foreign);
    Ok(())
}

#[tokio::test]
async fn abort_request_only_flags_the_callers_project_lease() -> TestResult {
    let (_db, pool) = fixture().await?;
    let first_project = Uuid::new_v4();
    let second_project = Uuid::new_v4();
    seed_thread(&pool, "abort-shared", ORG, first_project).await?;
    seed_thread(&pool, "abort-shared-other", ORG, second_project).await?;
    let _first = acquire_scoped(
        &pool,
        Some((ORG, first_project)),
        AGENT,
        Some("local"),
        "abort-shared",
        "abort-first-run",
    )
    .await
    .map_err(|_| "first scoped lease acquisition failed")?;
    let _second = acquire_scoped(
        &pool,
        Some((ORG, second_project)),
        AGENT,
        Some("local"),
        "abort-shared-other",
        "abort-second-run",
    )
    .await
    .map_err(|_| "second scoped lease acquisition failed")?;
    let flagged = request_abort(
        &pool,
        AGENT,
        Some("local"),
        "abort-shared",
        Some("abort-first-run"),
    )
    .await?;
    assert!(flagged);
    let rows: Vec<(String, bool)> = sqlx::query_as(
        "SELECT run_id, abort_requested FROM public.scarlett_agent_thread_leases \
             WHERE thread_id IN ('abort-shared','abort-shared-other') ORDER BY run_id",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        rows,
        vec![
            ("abort-first-run".to_owned(), true),
            ("abort-second-run".to_owned(), false),
        ]
    );
    seed_thread(&pool, "abort-shared", OTHER_ORG, first_project).await?;
    let foreign = request_abort(
        &pool,
        AGENT,
        Some("local"),
        "abort-shared",
        Some("abort-first-run"),
    )
    .await?;
    assert!(!foreign);
    Ok(())
}

#[tokio::test]
async fn unscoped_thread_abort_reports_foreign_lease_acceptance() -> TestResult {
    use crate::units::agent_subscribe::{abort_thread, storage_instance_id};

    let (db, pool) = fixture().await?;
    let project = Uuid::new_v4();
    let owner = Uuid::new_v4();
    let thread = "remote-legacy-abort-thread";
    let run = "remote-legacy-abort-run";
    seed_thread(&pool, thread, ORG, project).await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_agent_thread_leases
           (org_id, project_id, agent_id, resource_id, thread_id, owner, run_id, fence, expires_at)
           VALUES ($1, $2, $3, 'local', $4, $5, $6, 1, now() + interval '1 minute')"#,
    )
    .bind(ORG)
    .bind(project)
    .bind(AGENT)
    .bind(thread)
    .bind(owner)
    .bind(run)
    .execute(&pool)
    .await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    let instance = storage_instance_id(&storage);
    let read_lease = "SELECT owner, abort_requested FROM public.scarlett_agent_thread_leases WHERE thread_id=$1";
    let abort = |expected| async move {
        abort_thread(instance, AGENT, Some("local"), thread, Some(expected), false)
            .await
            .map_err(|error| std::io::Error::other(format!("thread abort failed: {error:?}")))
    };

    assert!(!abort("stale-run").await?);
    let stale: (Uuid, bool) = sqlx::query_as(read_lease).bind(thread).fetch_one(&pool).await?;
    assert_eq!(stale, (owner, false));

    assert!(abort(run).await?);
    let accepted: (Uuid, bool) = sqlx::query_as(read_lease).bind(thread).fetch_one(&pool).await?;
    assert_eq!(accepted, (owner, true));
    assert!(!abort(run).await?);
    Ok(())
}
