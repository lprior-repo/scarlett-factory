use std::{
    error::Error,
    future::Future,
    io,
    str::FromStr,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use scarlett_runtime::pg::thread_store::{
    ThreadStoreError, get_thread_by_id, patch_thread, patch_thread_at, patch_thread_scoped_at,
};
use serde_json::{Map, Value, json};
use sqlx::{Connection, PgConnection, PgPool, postgres::PgConnectOptions, postgres::PgPoolOptions};

fn lab_url(database: &str) -> Result<String, Box<dyn Error>> {
    let port = std::env::var("SCARLETT_TEST_PG_PORT").unwrap_or_else(|_| "54339".to_owned());
    Ok(format!(
        "postgres://factory:factory@127.0.0.1:{port}/{database}"
    ))
}

static NEXT_DATABASE: AtomicU64 = AtomicU64::new(0);

const SCHEMA: &str = r#"
CREATE TABLE public.scarlett_threads (
    id text NOT NULL PRIMARY KEY,
    "resourceId" text NOT NULL,
    title text,
    metadata jsonb,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now()
);
"#;

async fn with_database<F, Fut>(body: F) -> Result<(), Box<dyn Error>>
where
    F: FnOnce(PgPool) -> Fut,
    Fut: Future<Output = Result<(), Box<dyn Error>>>,
{
    let marker = lab_url("scarlett_pg_workflow_test")?;
    let admin_url = lab_url("postgres")?;
    if std::env::var("SCARLETT_PG_WORKFLOW_DISPOSABLE_DB").as_deref() != Ok("yes")
        || std::env::var("SCARLETT_PG_WORKFLOW_TEST_URL").as_deref() != Ok(marker.as_str())
    {
        return Err(io::Error::other("thread store tests require the disposable PostgreSQL lab").into());
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let name = format!(
        "thread_store_{}_{nanos}_{}",
        std::process::id(),
        NEXT_DATABASE.fetch_add(1, Ordering::Relaxed)
    );
    let mut admin = PgConnection::connect(&admin_url).await?;
    sqlx::query(&format!("CREATE DATABASE \"{name}\""))
        .execute(&mut admin)
        .await?;
    sqlx::query(&format!("ALTER DATABASE \"{name}\" SET timezone TO 'UTC'"))
        .execute(&mut admin)
        .await?;
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(PgConnectOptions::from_str(&admin_url)?.database(&name))
        .await?;
    let outcome: Result<(), Box<dyn Error>> = async {
        sqlx::raw_sql(SCHEMA).execute(&pool).await?;
        body(pool.clone()).await
    }
    .await;
    pool.close().await;
    sqlx::query(&format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"))
        .execute(&mut admin)
        .await?;
    outcome
}

async fn seed(
    pool: &PgPool,
    id: &str,
    resource: &str,
    title: Option<&str>,
    metadata: Option<Value>,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        r#"INSERT INTO public.scarlett_threads
           (id, "resourceId", title, metadata, "createdAt", "createdAtZ", "updatedAt", "updatedAtZ")
           VALUES ($1, $2, $3, $4, '2026-01-01 00:00:00', '2026-01-01T00:00:00Z',
                   '2026-01-01 00:00:00', '2026-01-01T00:00:00Z')"#,
    )
    .bind(id)
    .bind(resource)
    .bind(title)
    .bind(metadata.map(sqlx::types::Json))
    .execute(pool)
    .await?;
    Ok(())
}

fn object(value: Value) -> Result<Map<String, Value>, Box<dyn Error>> {
    match value {
        Value::Object(map) => Ok(map),
        other => Err(format!("expected a JSON object, got {other}").into()),
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn get_returns_the_thread_and_honours_the_resource_scope() -> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        seed(&pool, "t1", "r1", Some("first"), Some(json!({"k": 1}))).await?;

        let thread = get_thread_by_id(&pool, "t1", None)
            .await?
            .ok_or("t1 should exist")?;
        assert_eq!(thread.id, "t1");
        assert_eq!(thread.resource_id, "r1");
        assert_eq!(thread.title.as_deref(), Some("first"));
        assert_eq!(thread.metadata, json!({"k": 1}));
        assert_eq!(thread.created_at_ms, 1_767_225_600_000);

        assert!(get_thread_by_id(&pool, "t1", Some("r1")).await?.is_some());
        assert!(
            get_thread_by_id(&pool, "t1", Some("other"))
                .await?
                .is_none()
        );
        assert!(get_thread_by_id(&pool, "missing", None).await?.is_none());
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn patch_title_only_keeps_metadata_and_bumps_updated_at() -> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        seed(&pool, "t1", "r1", Some("old"), Some(json!({"keep": true}))).await?;

        let patched = patch_thread(&pool, "t1", Some("renamed"), None)
            .await?
            .ok_or("t1 should be patched")?;
        assert_eq!(patched.title.as_deref(), Some("renamed"));
        assert_eq!(patched.metadata, json!({"keep": true}));
        assert_eq!(patched.created_at_ms, 1_767_225_600_000);
        assert!(patched.updated_at_ms > 1_767_225_600_000);

        let reread = get_thread_by_id(&pool, "t1", None)
            .await?
            .ok_or("t1 should still exist")?;
        assert_eq!(reread, patched);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn patch_at_stamps_the_supplied_updated_at() -> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        seed(&pool, "t1", "r1", Some("old"), None).await?;
        let stamp = 1_767_311_999_123;

        let patched = patch_thread_at(&pool, stamp, "t1", Some("pinned"), None)
            .await?
            .ok_or("t1 should be patched")?;
        assert_eq!(patched.updated_at_ms, stamp);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn patch_metadata_merges_top_level_keys_and_leaves_title_alone() -> Result<(), Box<dyn Error>>
{
    with_database(|pool| async move {
        seed(
            &pool,
            "t1",
            "r1",
            Some("kept title"),
            Some(json!({"a": 1, "b": {"nested": true}})),
        )
        .await?;

        let patch = object(json!({"b": 2, "c": "new"}))?;
        let patched = patch_thread(&pool, "t1", None, Some(patch))
            .await?
            .ok_or("t1 should be patched")?;
        assert_eq!(patched.title.as_deref(), Some("kept title"));
        assert_eq!(patched.metadata, json!({"a": 1, "b": 2, "c": "new"}));

        let reread = get_thread_by_id(&pool, "t1", None)
            .await?
            .ok_or("t1 should still exist")?;
        assert_eq!(reread.metadata, json!({"a": 1, "b": 2, "c": "new"}));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn patch_metadata_over_null_metadata_starts_from_an_empty_object()
-> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        seed(&pool, "t1", "r1", None, None).await?;

        let patch = object(json!({"titlePinned": true}))?;
        let patched = patch_thread(&pool, "t1", Some("pinned"), Some(patch))
            .await?
            .ok_or("t1 should be patched")?;
        assert_eq!(patched.title.as_deref(), Some("pinned"));
        assert_eq!(patched.metadata, json!({"titlePinned": true}));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn scoped_patch_rejects_a_thread_already_moved_to_another_resource()
-> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        seed(
            &pool,
            "t1",
            "moved-resource",
            Some("moved"),
            Some(json!({"keep": true})),
        )
        .await?;
        let mut planned = false;
        let patched =
            patch_thread_scoped_at(&pool, 1_767_312_000_000, "t1", "old-resource", |_| {
                planned = true;
                Ok::<_, ThreadStoreError>((Some("stale observer title".to_owned()), None))
            })
            .await?;

        assert!(patched.is_none());
        assert!(!planned);
        let current = get_thread_by_id(&pool, "t1", Some("moved-resource"))
            .await?
            .ok_or("moved thread should still exist")?;
        assert_eq!(current.title.as_deref(), Some("moved"));
        assert_eq!(current.metadata, json!({"keep": true}));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn scoped_patch_plans_after_waiting_for_a_concurrent_metadata_update()
-> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        seed(
            &pool,
            "t1",
            "r1",
            Some("before"),
            Some(json!({"scarlett":{"om":{"currentTask":"before"}}})),
        )
        .await?;

        let mut held = pool.begin().await?;
        let holder: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *held)
            .await?;
        sqlx::query("SELECT id FROM public.scarlett_threads WHERE id = 't1' FOR UPDATE")
            .execute(&mut *held)
            .await?;

        let task_pool = pool.clone();
        let patch = tokio::spawn(async move {
            patch_thread_scoped_at(&task_pool, 1_767_312_000_000, "t1", "r1", |current| {
                let mut metadata = current.metadata.as_object().cloned().unwrap_or_default();
                let latest_task = current.metadata["scarlett"]["om"]["currentTask"].clone();
                metadata.insert("plannedFromTask".to_owned(), latest_task);
                Ok::<_, ThreadStoreError>((Some("planned".to_owned()), Some(metadata)))
            })
            .await
        });

        let waiting = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let waiting = sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS (
                        SELECT 1 FROM pg_stat_activity
                        WHERE datname = current_database() AND wait_event_type = 'Lock'
                          AND $1 = ANY(pg_blocking_pids(pid))
                    )",
                )
                .bind(holder)
                .fetch_one(&pool)
                .await?;
                if waiting {
                    return Ok::<_, sqlx::Error>(true);
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
        if !matches!(waiting, Ok(Ok(true))) {
            held.rollback().await?;
            patch.abort();
            return Err("scoped patch did not wait on the held row lock".into());
        }

        sqlx::query(
            r#"UPDATE public.scarlett_threads
               SET metadata = '{"scarlett":{"om":{"currentTask":"committed-latest"}}}'::jsonb
               WHERE id = 't1'"#,
        )
        .execute(&mut *held)
        .await?;
        held.commit().await?;

        let patched = patch
            .await??
            .ok_or("scoped thread should be patched after the lock is released")?;
        assert_eq!(
            patched.metadata["scarlett"]["om"]["currentTask"],
            "committed-latest"
        );
        assert_eq!(patched.metadata["plannedFromTask"], "committed-latest");
        assert_eq!(patched.title.as_deref(), Some("planned"));
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL lab: SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes + SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn patch_of_an_unknown_thread_returns_none_and_writes_nothing() -> Result<(), Box<dyn Error>>
{
    with_database(|pool| async move {
        seed(&pool, "t1", "r1", Some("untouched"), Some(json!({"a": 1}))).await?;

        assert!(
            patch_thread(&pool, "missing", Some("x"), None)
                .await?
                .is_none()
        );
        assert!(
            patch_thread(&pool, "missing", None, Some(object(json!({"x": 1}))?))
                .await?
                .is_none()
        );

        let reread = get_thread_by_id(&pool, "t1", None)
            .await?
            .ok_or("t1 should exist")?;
        assert_eq!(reread.title.as_deref(), Some("untouched"));
        assert_eq!(reread.metadata, json!({"a": 1}));
        Ok(())
    })
    .await
}
